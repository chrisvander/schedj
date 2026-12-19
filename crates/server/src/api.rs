use crate::{atproto::Space, calendar::Google, schedule::App};
use atrium_xrpc::XrpcClient;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use lexicons::com::schedj::{book, get_availability as available};
use std::sync::Arc;

#[derive(Debug)]
pub enum Error {
    InvalidRequest,
    SlotUnavailable,
    CalendarUnavailable,
}
pub type Result<T> = std::result::Result<T, Error>;

impl From<anyhow::Error> for Error {
    fn from(_: anyhow::Error) -> Self {
        Self::CalendarUnavailable
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::InvalidRequest => StatusCode::BAD_REQUEST,
            Self::SlotUnavailable => StatusCode::CONFLICT,
            Self::CalendarUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        };
        (status, Json(serde_json::json!({"error":format!("{self:?}")}))).into_response()
    }
}

pub fn router<T: XrpcClient + Send + Sync + 'static>(space: Space<T>, google: Option<Google>) -> Router {
    let app = Arc::new(App { space, google });
    // Serve the OAuth metadata and JWKS while an expired session is refreshing.
    let startup = app.clone();
    tokio::spawn(async move {
        if startup.recover().await.is_err() {
            eprintln!("Cannot read the schedule Space. Check authorization.")
        }
    });
    type Shared<T> = State<Arc<App<T>>>;
    let ready = |State(app): Shared<T>| async move {
        let now = atrium_api::types::string::Datetime::now();
        let end = atrium_api::types::string::Datetime::new(*now.as_ref() + chrono::Duration::minutes(1));
        tokio::try_join!(app.space.check(), app.busy(&now, &end))?;
        Ok::<_, Error>(StatusCode::NO_CONTENT)
    };
    let availability = |State(app): Shared<T>, q: ResultQuery| async move {
        app.availability(q.map_err(|_| Error::InvalidRequest)?.0).await.map(Json)
    };
    let book = |State(app): Shared<T>, body: ResultBody| async move {
        app.book(body.map_err(|_| Error::InvalidRequest)?.0).await.map(Json)
    };
    Router::new()
        .route("/health/live", get(|| async { StatusCode::NO_CONTENT }))
        .route("/health/ready", get(ready))
        .route(&format!("/xrpc/{}", available::NSID), get(availability))
        .route(&format!("/xrpc/{}", book::NSID), post(book))
        .with_state(app)
}
type ResultQuery = std::result::Result<Query<available::ParametersData>, axum::extract::rejection::QueryRejection>;
type ResultBody = std::result::Result<Json<book::InputData>, axum::extract::rejection::JsonRejection>;

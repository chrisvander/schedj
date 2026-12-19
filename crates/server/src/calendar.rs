use crate::secrets::{Secrets, credential};
use anyhow::{Result, ensure};
use atrium_api::types::string::Datetime;
use axum::{Router, extract::Query, routing::get};
use lexicons::com::schedj::{booking::Record, get_availability::AvailabilitySlotData as Slot};
use oauth2::{basic::BasicClient, *};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, from_value, json};
use std::{
    env::var,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

type OAuth = BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;
const API: &str = "https://www.googleapis.com/calendar/v3";
const EVENTS: &str = "calendars/primary/events";

pub struct Google {
    http: Client,
    oauth: OAuth,
    secrets: Secrets,
    token: Mutex<Option<(Instant, AccessToken)>>,
}

impl Google {
    pub fn new(secrets: Secrets, origin: &str) -> Result<Self> {
        let http =
            Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15)).build()?;
        let oauth = BasicClient::new(ClientId::new(var("GOOGLE_CLIENT_ID")?))
            .set_client_secret(ClientSecret::new(credential("google-secret")?))
            .set_auth_type(AuthType::RequestBody)
            .set_auth_uri(AuthUrl::new("https://accounts.google.com/o/oauth2/v2/auth".into())?)
            .set_token_uri(TokenUrl::new("https://oauth2.googleapis.com/token".into())?)
            .set_redirect_uri(RedirectUrl::new(format!("{origin}/oauth/google"))?);
        Ok(Self { http, oauth, secrets, token: Mutex::default() })
    }

    pub fn connect(self) -> Router {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let scopes =
            ["freebusy", "events.owned"].map(|s| Scope::new(format!("https://www.googleapis.com/auth/calendar.{s}")));
        let (url, state) = self
            .oauth
            .authorize_url(CsrfToken::new_random)
            .add_scopes(scopes)
            .add_extra_param("access_type", "offline")
            .add_extra_param("prompt", "consent")
            .set_pkce_challenge(challenge)
            .url();
        println!("Open {url}");
        let setup = std::sync::Arc::new((self, state, Mutex::new(Some(verifier))));
        Router::new().route(
            "/oauth/google",
            get(move |Query(params): Query<atrium_oauth::CallbackParams>| async move {
                let (google, state, verifier) = &*setup;
                let deny = StatusCode::BAD_REQUEST;
                if params.state.as_ref() != Some(state.secret()) {
                    return Err(deny);
                }
                let token = google
                    .oauth
                    .exchange_code(AuthorizationCode::new(params.code))
                    .set_pkce_verifier(verifier.lock().await.take().ok_or(deny)?)
                    .request_async(&google.http)
                    .await
                    .map_err(|_| deny)?;
                google.secrets.save("google", token.refresh_token().ok_or(deny)?).await.map_err(|_| deny)?;
                Ok("Google connected. Restart Schedj.")
            }),
        )
    }

    async fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let mut token = self.token.lock().await;
        if token.as_ref().is_none_or(|(exp, _)| *exp <= Instant::now()) {
            let refresh = self.secrets.load("google").await?;
            let reply = self.oauth.exchange_refresh_token(&refresh).request_async(&self.http).await?;
            if let Some(new) = reply.refresh_token() {
                self.secrets.save("google", new).await?
            }
            let ttl = reply.expires_in().unwrap_or_default().saturating_sub(Duration::from_secs(60));
            *token = Some((Instant::now() + ttl, reply.access_token().clone()));
        }
        Ok(self.http.request(method, format!("{API}/{path}")).bearer_auth(token.as_ref().unwrap().1.secret()))
    }

    pub async fn busy(&self, start: &Datetime, end: &Datetime) -> Result<Vec<Slot>> {
        let body = json!({"timeMin":start,"timeMax":end,"items":[{"id":"primary"}]});
        let request = self.request(Method::POST, "freeBusy").await?;
        let reply = request.json(&body).send().await?.error_for_status()?.json::<Value>().await?;
        let calendar = &reply["calendars"]["primary"];
        ensure!(calendar.get("errors").is_none());
        let ranges: Vec<Slot> = from_value(calendar["busy"].clone())?;
        ensure!(ranges.iter().all(|r| r.start < r.end));
        Ok(ranges)
    }

    pub async fn event(&self, row: &Record, create: bool) -> Result<bool> {
        let id = row.provider_event_id.as_deref().ok_or_else(|| anyhow::anyhow!("Missing event ID"))?;
        ensure!(id == row.booking_id.replace('-', ""));
        let result = if create {
            let event = json!({"id":id,"summary":format!("Meeting with {}",row.attendee_name),
                "start":{"dateTime":row.start},"end":{"dateTime":row.end},
                "attendees":[{"email":row.attendee_email,"displayName":row.attendee_name}]});
            self.request(Method::POST, &format!("{EVENTS}?sendUpdates=all")).await?.json(&event).send().await?
        } else {
            self.request(Method::GET, &format!("{EVENTS}/{id}")).await?.send().await?
        };
        if create && result.status() == StatusCode::BAD_REQUEST {
            return Ok(false);
        }
        let data = result.error_for_status()?.json::<Value>().await?;
        ensure!(
            data["id"] == id
                && data["status"] == "confirmed"
                && from_value::<Datetime>(data["start"]["dateTime"].clone())? == row.start
                && from_value::<Datetime>(data["end"]["dateTime"].clone())? == row.end
        );
        Ok(true)
    }
}

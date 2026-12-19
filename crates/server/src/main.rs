mod api;
mod atproto;
mod calendar;
mod schedule;
mod secrets;

use crate::{
    atproto::Space,
    calendar::Google,
    secrets::{Secrets, credential},
};
use anyhow::{Result, ensure};
use atrium_api::types::string::Did;
use atrium_identity::{did::*, handle::*};
use atrium_oauth::{store::state::MemoryStateStore, *};
use axum::{Json, Router, extract::Query, http::StatusCode, routing::get};
use std::{env, sync::Arc};

fn resolvers() -> OAuthResolverConfig<CommonDidResolver<DefaultHttpClient>, AppViewHandleResolver<DefaultHttpClient>> {
    let http_client = Arc::new(DefaultHttpClient::default());
    OAuthResolverConfig {
        did_resolver: CommonDidResolver::new(CommonDidResolverConfig {
            plc_directory_url: DEFAULT_PLC_DIRECTORY_URL.into(),
            http_client: http_client.clone(),
        }),
        handle_resolver: AppViewHandleResolver::new(AppViewHandleResolverConfig {
            service_url: "https://public.api.bsky.app".into(),
            http_client,
        }),
        authorization_server_metadata: Default::default(),
        protected_resource_metadata: Default::default(),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let did = Did::new(env::var("SCHEDJ_DID")?).map_err(anyhow::Error::msg)?;
    let origin = env::var("SCHEDJ_ORIGIN")?;
    ensure!(origin.starts_with("https://") && !origin.ends_with('/'));
    let command = env::args().nth(1).unwrap_or_else(|| "serve".into());
    let setup = command == "init";
    let secrets = Secrets(did.clone(), if setup { "setup" } else { "at" });
    let metadata_path = if setup { "/setup-metadata.json" } else { "/client-metadata.json" };
    let access = if setup {
        "space:com.schedj.schedule?skey=self&manage=create&action=read_self"
    } else {
        "space:com.schedj.schedule?skey=self&action=read_self&action=create&action=update&collection=com.schedj.booking"
    };
    let scopes = vec![Scope::Known(KnownScope::Atproto), Scope::Unknown(access.into())];
    let key: jose_jwk::Jwk = serde_json::from_str(&credential("at-key")?)?;
    ensure!(matches!(&key.key, jose_jwk::Key::Ec(k) if k.crv == jose_jwk::EcCurves::P256 && k.d.is_some()));
    let client = Arc::new(OAuthClient::new(OAuthClientConfig {
        client_metadata: AtprotoClientMetadata {
            client_id: format!("{origin}{metadata_path}"),
            client_uri: Some(origin.clone()),
            redirect_uris: vec![format!("{origin}/oauth/atproto")],
            scopes: scopes.clone(),
            token_endpoint_auth_method: AuthMethod::PrivateKeyJwt,
            token_endpoint_auth_signing_alg: Some("ES256".into()),
            jwks_uri: Some(format!("{origin}/jwks.json")),
            grant_types: vec![GrantType::AuthorizationCode, GrantType::RefreshToken],
        },
        keys: Some(vec![key]),
        state_store: MemoryStateStore::default(),
        session_store: secrets.clone(),
        resolver: resolvers(),
    })?);
    let metadata = client.client_metadata.clone();
    let jwks = client.jwks();
    let addr = env::var("SCHEDJ_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let routes = match command.as_str() {
        "init" | "connect" => {
            let auth = client.clone();
            let actor = did.clone();
            // The authorization server fetches client metadata during PAR. Listen first.
            tokio::spawn(async move {
                match auth.authorize(actor.as_str(), AuthorizeOptions { scopes, ..Default::default() }).await {
                    Ok(url) => println!("Open {url}"),
                    Err(_) => eprintln!("Authorization failed. Check the DID, client metadata and HTTPS callback."),
                }
            });
            Router::new().route(
                "/oauth/atproto",
                get(move |Query(params): Query<CallbackParams>| async move {
                    let deny = StatusCode::BAD_REQUEST;
                    let (session, _) = client.callback(params, Default::default()).await.map_err(|_| deny)?;
                    let space = Space::new(did, session);
                    if setup {
                        space.provision().await.map_err(|_| deny)?;
                        client.revoke(&space.did).await.map_err(|_| deny)?;
                        Ok::<_, StatusCode>("Space ready. Stop setup and run connect.")
                    } else {
                        space.check().await.map_err(|_| deny)?;
                        Ok("Organizer connected. Restart Schedj.")
                    }
                }),
            )
        }
        "google" => Google::new(secrets, &origin)?.connect(),
        "serve" => {
            let google = match env::var("SCHEDJ_PROVIDER").as_deref() {
                Ok("google") => Some(Google::new(secrets, &origin)?),
                Ok("demo") => None,
                _ => anyhow::bail!("Set SCHEDJ_PROVIDER to demo or google"),
            };
            let session = client.restore(&did).await.map_err(|_| anyhow::anyhow!("Run connect to authorize Schedj"))?;
            api::router(Space::new(did, session), google)
        }
        _ => anyhow::bail!("Use init, connect, google or serve"),
    };
    let app = routes
        .route(metadata_path, get(|| async move { Json(metadata) }))
        .route("/jwks.json", get(|| async move { Json(jwks) }));
    axum::serve(listener, app).await?;
    Ok(())
}

pub mod auth;
pub mod batch;
pub mod bills;
pub mod blobs;
pub mod calls;
pub mod ci;
pub mod context;
pub mod db;
pub mod dictation;
pub mod downloads;
pub mod exa;
pub mod files;
pub mod find;
pub mod follow;
pub mod github;
pub mod github_auth;
mod held_images;
pub mod hub;
pub mod import;
pub mod keys;
pub mod lifecycle;
pub mod machine_usage;
pub mod manage;
mod mcp_pages;
pub mod model_prices;
pub mod notify;
pub mod older_git;
pub mod own;
pub mod phone;
pub mod plan;
pub mod pricing;
pub mod providers;
pub mod reminders;
pub mod rent;
pub mod renting;
pub mod schedule;
pub mod schema;
pub mod search;
pub mod secrets;
pub mod servers;
pub mod session_files;
pub mod shrink;
pub mod starting;
pub mod storage;
pub mod themes;
pub mod timestamps;
mod tool_input;
pub mod tools;
pub mod tunnels;
pub mod ua;
pub mod update;
pub mod uploads;
pub mod usage;
pub mod usage_stats;
pub mod web;
pub mod webpush;
pub mod worktrees;
pub mod ws;

use std::path::PathBuf;

use anyhow::Result;
use axum::Router;
use axum::routing::{get, post};

use crate::auth::AppState;
use crate::hub::Hub;
use crate::providers::Providers;

pub struct Options {
    pub data: PathBuf,
    pub public_url: String,
    pub dev_no_auth: bool,
    pub storage: Option<std::sync::Arc<storage::Storage>>,
}

pub struct Built {
    pub router: Router,
    pub state: AppState,
}

pub fn private_folder(data: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(data)?;
    if let Err(e) = corra_host::private::dir(data) {
        tracing::warn!(
            "couldn't keep {} from other users of this computer: {e}",
            data.display()
        );
    }
    Ok(())
}

pub async fn build(opts: Options) -> Result<Built> {
    build_reporting(opts, &starting::Starting::default()).await
}

pub async fn build_reporting(opts: Options, starting: &starting::Starting) -> Result<Built> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    private_folder(&opts.data)?;
    let checkpoints = match opts.storage {
        Some(_) => db::Checkpoints::Litestream,
        None => db::Checkpoints::Sqlite,
    };
    let path = opts.data.join("corra.db");
    starting.phase("opening the database");
    let ticker = starting.ticker();
    let db =
        tokio::task::spawn_blocking(move || db::Db::open(&path, checkpoints, ticker)).await??;
    starting.phase("reading the keys");
    let secrets = secrets::Secrets::open(db.clone(), &opts.data).await?;
    let store = blobs::Store::new(&opts.data, opts.storage.clone());
    store.clear_spool().await;
    let hub = Hub::new(
        db,
        Providers::new(opts.public_url.clone()),
        secrets,
        opts.data.clone(),
        store,
    );
    hub.set_address(&opts.public_url);
    hub.refresh_servers().await;
    import::remember(&hub).await?;
    dictation::carry_on(&hub);
    let auth = auth::Auth::new(&opts.public_url, opts.dev_no_auth);
    auth::load_access_key(&hub, &auth, &opts.data).await?;
    starting.phase("keeping the images of messages on their way");
    hub.keep_waiting_images().await;
    starting.phase("picking up the requests left from before the restart");
    if let Err(e) = hub.restore_requests().await {
        tracing::warn!("couldn't pick up the requests left from before the restart: {e:#}");
    }
    hub.restore_held_finishes().await;
    starting.phase("starting the hub's jobs");
    lifecycle::spawn(hub.clone()).await;
    update::spawn(hub.clone());
    let state = AppState {
        hub,
        auth,
        data: opts.data.clone(),
        themes: std::sync::Arc::new(themes::Shelf::new(&opts.data)),
    };
    Ok(Built {
        router: routes().with_state(state.clone()),
        state,
    })
}

fn routes() -> Router<AppState> {
    let large = Router::new()
        .route("/runner/files/{thread}", get(files::list).put(files::save))
        .route(
            "/runner/blob/{thread}/{sha256}",
            axum::routing::put(files::put_image),
        )
        .route("/git/{*path}", get(older_git::relay).post(older_git::relay))
        .layer(axum::extract::DefaultBodyLimit::max(256 << 20));
    let streams = Router::new()
        .route(
            "/runner/download/{transfer}",
            axum::routing::put(downloads::receive),
        )
        .route("/upload/{thread}", post(uploads::upload))
        .route("/runner/upload/{transfer}", get(uploads::serve_to_runner))
        .layer(axum::extract::DefaultBodyLimit::disable());
    Router::new()
        .route("/runner", get(ws::runner_ws))
        .route("/app", get(ws::app_ws))
        .route("/download/{ticket}", get(downloads::serve))
        .route("/media/{thread}", get(files::media))
        .route("/blob/{sha256}", get(files::blob))
        .route("/themes", get(themes::list))
        .route("/themes/{id}/{version}/{file}", get(themes::file))
        .route("/auth/state", get(auth::state))
        .route("/auth/logout", post(auth::logout))
        .route("/runner/chunks/{thread}", post(files::missing))
        .route("/runner/chunks/{thread}/links", post(files::links))
        .route(
            "/runner/chunk/{thread}/{sha256}",
            get(files::get_chunk).put(files::put_chunk),
        )
        .route("/runner/skill/{sha256}", get(files::skill_file))
        .route(
            "/healthz",
            get(|| async {
                (
                    [
                        ("access-control-allow-origin", "*".to_string()),
                        (
                            corra_proto::launcher::VERSION_HEADER,
                            update::VERSION.to_string(),
                        ),
                        (
                            corra_proto::launcher::SCHEMA_HEADER,
                            db::SCHEMA_VERSION.to_string(),
                        ),
                    ],
                    "ok",
                )
            }),
        )
        .route("/auth/key", post(auth::key_login))
        .route("/auth/pair/start", post(auth::pair_start))
        .route("/auth/pair/finish", post(auth::pair_finish))
        .route("/auth/pair/machine", post(auth::pair_machine_start))
        .route("/pair/machine", post(auth::pair_machine_finish))
        .route("/pair/{code}", get(auth::pair_machine_script))
        .route("/pair/{code}/runner", get(auth::pair_machine_runner))
        .route("/mcp/client.json", get(mcp_pages::client_document))
        .route("/mcp/signed-in", get(mcp_pages::signed_in))
        .route("/server", get(servers::socket))
        .route("/server/join", post(servers::join))
        .route("/server/{code}", get(servers::line))
        .route("/server/{code}/runner", get(servers::runner))
        .route("/dist/runner", get(files::runner_binary))
        .route("/dist/runner/sums", get(files::runner_sums))
        .route("/dist/runner/sig", get(files::runner_sig))
        .layer(axum::extract::DefaultBodyLimit::max(2 << 20))
        .merge(large)
        .merge(streams)
}

#[derive(Clone, Copy)]
struct Compressible;

impl tower_http::compression::Predicate for Compressible {
    fn should_compress<B>(&self, response: &axum::http::Response<B>) -> bool
    where
        B: axum::body::HttpBody,
    {
        let ct = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if response
            .headers()
            .get(axum::http::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("attachment"))
        {
            return false;
        }
        if ct.starts_with("application/octet-stream")
            || ct.starts_with("application/gzip")
            || ct.starts_with("application/zip")
            || ct.starts_with("application/x-git-")
            || ct.starts_with("font/woff2")
            || ct.starts_with("image/png")
            || ct.starts_with("image/jpeg")
            || ct.starts_with("image/webp")
            || ct.starts_with("image/avif")
            || ct.starts_with("image/gif")
        {
            return false;
        }
        tower_http::compression::DefaultPredicate::new().should_compress(response)
    }
}

async fn ends_once(response: axum::response::Response) -> axum::response::Response {
    use http_body_util::BodyExt;
    response.map(|body| axum::body::Body::new(body.fuse()))
}

pub fn finish(router: Router) -> Router {
    use axum::http::{HeaderValue, header};
    use tower_http::set_header::SetResponseHeaderLayer;
    let csp = HeaderValue::from_str(&web::csp()).expect("a valid header");
    router
        .fallback(web::static_handler)
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            csp,
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        ))
        .layer(axum::middleware::map_response(ends_once))
        .layer(tower_http::compression::CompressionLayer::new().compress_when(Compressible))
        .layer(axum::middleware::from_fn(web::vary_etag))
}

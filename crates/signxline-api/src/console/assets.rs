use axum::{
    extract::Path,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
};

struct App {
    page: &'static str,
    files: &'static [File],
}
struct File {
    name: &'static str,
    plain: &'static [u8],
    gzip: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/console.rs"));

pub(super) async fn page() -> Response {
    match &APP {
        Some(app) => Html(app.page).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Run make console, then rebuild signxline.",
        )
            .into_response(),
    }
}

fn asset(name: &str, gzip: bool) -> Option<&'static [u8]> {
    let file = APP.as_ref()?.files.iter().find(|file| file.name == name)?;
    Some(if gzip { file.gzip } else { file.plain })
}

#[derive(Clone)]
pub(super) struct Public;

pub(super) async fn file(Path(name): Path<String>, headers: HeaderMap) -> Response {
    let gzip = takes_gzip(&headers);
    let Some(data) = asset(&name, gzip) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if name.ends_with(".js") {
        "text/javascript"
    } else {
        "text/css"
    };
    let mut response = (
        [
            ("content-type", mime),
            ("vary", "accept-encoding"),
            ("cache-control", "public, max-age=31536000, immutable"),
        ],
        data,
    )
        .into_response();
    if gzip {
        response
            .headers_mut()
            .insert("content-encoding", "gzip".parse().unwrap());
    }
    response.extensions_mut().insert(Public);
    response
}

fn takes_gzip(headers: &HeaderMap) -> bool {
    let values = headers.get_all("accept-encoding").iter();
    let mut codings = values
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','));
    codings.any(|coding| {
        let (name, weight) = coding.split_once(';').unwrap_or((coding, "q=1"));
        let weight = weight.trim().strip_prefix("q=").map(str::parse::<f32>);
        name.trim().eq_ignore_ascii_case("gzip") && matches!(weight, Some(Ok(q)) if q > 0.0)
    })
}

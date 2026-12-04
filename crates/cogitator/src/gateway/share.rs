use super::{AppState, MAX_BODY, MAX_MEDIA_BODY, MAX_UPLOAD, error, fleet, model_of};
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{DefaultBodyLimit, FromRequest, MatchedPath, Multipart, Request};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use cogitator_core::keys::{Class, GrantKind, ShareGrant};

pub(super) const REDEEM: &str = "/v1/cogitator/share/redeem";
pub(super) const ME: &str = "/v1/cogitator/share/me";
pub(super) const REQUESTS: &str = "/v1/cogitator/share/requests";

#[derive(Clone)]
pub(super) struct Grant {
    pub(super) owner: String,
    pub(super) person_id: String,
    pub(super) person: String,
    pub(super) device_id: String,
    pub(super) device: String,
    pub(super) grants: Vec<ShareGrant>,
}

impl Grant {
    pub(super) fn allows(&self, id: &str, kind: GrantKind) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.id == id && grant.kind == kind)
    }

    fn select(&self, id: &str) -> Option<&ShareGrant> {
        self.grants
            .iter()
            .filter(|grant| grant.id == id)
            .min_by_key(|grant| grant.kind != GrantKind::Model)
    }
}

pub(super) fn candidates(state: &AppState, grant: &ShareGrant) -> Vec<String> {
    match grant.kind {
        GrantKind::Role if state.manager.is_role(&grant.id) => state.manager.candidates(&grant.id),
        GrantKind::Model if grant.id.contains('@') => vec![grant.id.clone()],
        GrantKind::Model => state.manager.model_candidates(&grant.id),
        GrantKind::Role => Vec::new(),
    }
}

pub(super) fn media_model(state: &AppState, grant: &ShareGrant) -> Option<String> {
    if grant.kind == GrantKind::Model
        && state
            .manager
            .sd_config()
            .is_some_and(|sd| sd.model(&grant.id).is_some())
    {
        return Some(grant.id.clone());
    }
    candidates(state, grant).into_iter().find_map(|id| {
        if id == super::MEDIA_ENGINE_ID && state.manager.media_config().is_some() {
            return Some(id);
        }
        state
            .manager
            .sd_config()?
            .models
            .iter()
            .find(|model| model.engine_id() == id)
            .map(|model| model.name.clone())
    })
}

pub(super) fn media_description(
    state: &AppState,
    backend: &str,
    id: &str,
) -> Option<serde_json::Value> {
    use serde_json::json;
    if backend == super::MEDIA_ENGINE_ID {
        return Some(json!({"name": id, "kind": "image", "engine": "comfyui", "edit": false}));
    }
    let model = state.manager.sd_config()?.model(backend)?;
    let kind = match model.kind {
        cogitator_core::config::SdKind::Image => "image",
        cogitator_core::config::SdKind::Video => "video",
    };
    Some(json!({"name": id, "kind": kind, "engine": "sd", "edit": model.edit}))
}

#[derive(Clone, Copy)]
pub(super) enum Route {
    Read,
    Control,
    Json,
    Transcription,
    MediaSubmit,
}

impl Route {
    pub(super) fn of(req: &Request) -> Option<Self> {
        let path = req.uri().path();
        let matched = req
            .extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str);
        match (req.method(), path, matched) {
            (&Method::GET | &Method::HEAD | &Method::DELETE, ME, _)
            | (&Method::GET | &Method::HEAD | &Method::POST, REQUESTS, _) => Some(Self::Control),
            (&Method::POST, "/v1/chat/completions" | "/v1/embeddings" | "/v1/audio/speech", _) => {
                Some(Self::Json)
            }
            (&Method::POST, "/v1/audio/transcriptions", _) => Some(Self::Transcription),
            (&Method::POST, "/api/v1/media/jobs", _) => Some(Self::MediaSubmit),
            (
                &Method::GET | &Method::HEAD,
                "/v1/models"
                | "/v1/cogitator/capabilities"
                | "/api/v1/media/jobs"
                | "/api/v1/media/models"
                | "/api/v1/media/tasks",
                _,
            ) => Some(Self::Read),
            (
                &Method::GET | &Method::HEAD,
                _,
                Some("/api/v1/media/jobs/{id}" | "/api/v1/media/jobs/{id}/files/{index}"),
            )
            | (&Method::POST, _, Some("/api/v1/media/jobs/{id}/cancel")) => Some(Self::Read),
            (&Method::POST, _, _)
                if path
                    .strip_prefix("/v1/images/")
                    .is_some_and(safe_image_path) =>
            {
                Some(Self::Json)
            }
            _ => None,
        }
    }
}

fn safe_image_path(rest: &str) -> bool {
    // The upstream URL parser must see the same path segments as the gateway.
    rest.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    })
}

#[derive(Clone)]
pub(super) struct ValidatedModel(pub(super) ShareGrant);

pub(super) enum RequestError {
    BodyTooLarge,
    ModelNotShared,
}

impl IntoResponse for RequestError {
    fn into_response(self) -> Response {
        match self {
            Self::BodyTooLarge => error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "request body too large",
            ),
            Self::ModelNotShared => error(
                StatusCode::FORBIDDEN,
                "model_not_shared",
                "the request must name a shared model",
            ),
        }
    }
}

pub(super) async fn prepare_proxy(
    state: &AppState,
    req: Request,
    grant: &Grant,
    route: Route,
) -> Result<(Request, Class), RequestError> {
    let (mut parts, body) = req.into_parts();
    let transcription = matches!(route, Route::Transcription);
    let content_type = parts.headers.get(header::CONTENT_TYPE);
    let multipart = transcription
        || (parts.uri.path() == "/v1/images/edits"
            && content_type
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("multipart/form-data")));
    let limit = match route {
        Route::Transcription => MAX_UPLOAD,
        Route::MediaSubmit => MAX_MEDIA_BODY,
        _ => MAX_BODY,
    };
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| RequestError::BodyTooLarge)?;
    let model = if multipart {
        multipart_model(content_type, &bytes).await
    } else {
        #[derive(serde::Deserialize)]
        struct ModelField {
            model: String,
        }
        if bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
            return Err(RequestError::ModelNotShared);
        }
        serde_json::from_slice::<ModelField>(&bytes)
            .ok()
            .map(|field| field.model)
    };
    let model = model.ok_or(RequestError::ModelNotShared)?;
    let selected = grant
        .select(&model)
        .filter(|grant| grant.kind != GrantKind::Role || state.manager.is_role(&model))
        .ok_or(RequestError::ModelNotShared)?;
    let class = if parts
        .headers
        .get(fleet::CLASS_HEADER)
        .is_some_and(|v| v == "low")
    {
        Class::Low
    } else {
        selected.class
    };
    if !multipart {
        parts.headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
    }
    parts.extensions.insert(ValidatedModel(selected.clone()));
    Ok((Request::from_parts(parts, Body::from(bytes)), class))
}

async fn multipart_model(content_type: Option<&HeaderValue>, bytes: &Bytes) -> Option<String> {
    let content_type = content_type?;
    let ct = content_type
        .to_str()
        .ok()?
        .starts_with("multipart/form-data")
        .then_some(content_type)?;
    let mut request = Request::new(Body::from(bytes.clone()));
    request
        .headers_mut()
        .insert(header::CONTENT_TYPE, ct.clone());
    DefaultBodyLimit::disable().apply(&mut request);
    let mut form = Multipart::from_request(request, &()).await.ok()?;
    let mut model = None;
    while let Some(mut field) = form.next_field().await.ok()? {
        if field.name() == Some("model") {
            if model.is_some() || field.file_name().is_some() {
                return None;
            }
            model = Some(String::from_utf8(field.bytes().await.ok()?.to_vec()).ok()?);
        } else {
            while field.chunk().await.ok()?.is_some() {}
        }
    }
    let model = model?;
    // Fleet rewrites use the raw field offset, so it must agree with the multipart parser.
    let needle = b"name=\"model\"";
    if bytes
        .windows(needle.len())
        .filter(|window| *window == needle)
        .nth(1)
        .is_some()
        || model_of(ct.to_str().ok(), bytes).as_deref() != Some(&model)
    {
        return None;
    }
    Some(model)
}

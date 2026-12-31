//! Conditional reads for database-backed fleet views.
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use helmroom_core::Principal;
use helmroom_core::contract::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::error::{CaptainError, ErrorCode};
use serde::Serialize;

use super::{AppState, extract_session_cookie};

pub(super) struct Validator {
    tag: HeaderValue,
    matched: bool,
}

impl Validator {
    /// Sample before reading any rows. A concurrent mutation may cause an
    /// extra fetch, but can never label old data with the newer revision.
    pub(super) fn new(
        state: &AppState,
        principal: &Principal,
        headers: &HeaderMap,
        resource: &impl Serialize,
    ) -> Result<Self, CaptainError> {
        Self::from_revision(
            state,
            principal,
            headers,
            &(
                resource,
                state.store.data_revision()?,
                state.supervisor.run_revision(),
            ),
        )
    }

    pub(super) fn from_revision(
        state: &AppState,
        principal: &Principal,
        headers: &HeaderMap,
        resource: &impl Serialize,
    ) -> Result<Self, CaptainError> {
        // Principal includes workspace, actor, token ID, mission/worker bounds
        // and scopes. Restarting the daemon resets SQLite and run counters.
        let session = if principal.token_id.is_none() {
            extract_session_cookie(headers)
                .as_deref()
                .map(helmroom_store::hash_token)
        } else {
            None
        };
        let key = (
            state.validator_epoch.as_bytes(),
            principal,
            session,
            resource,
        );
        let bytes = serde_json::to_vec(&key).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Cannot encode validator: {err}"),
                "Retry the request.",
            )
        })?;
        let opaque = format!("\"{}\"", blake3::hash(&bytes).to_hex());
        let tag = HeaderValue::from_str(&format!("W/{opaque}")).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Invalid validator: {err}"),
                "Retry the request.",
            )
        })?;
        let matched = headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|line| line.split(','))
            .map(str::trim)
            .any(|value| value == "*" || value.strip_prefix("W/").unwrap_or(value) == opaque);
        Ok(Self { tag, matched })
    }

    pub(super) fn not_modified(&self) -> Option<Response> {
        self.matched.then(|| {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            response
                .headers_mut()
                .insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
            self.attach(response)
        })
    }

    fn attach(&self, mut response: Response) -> Response {
        let headers = response.headers_mut();
        headers.insert(header::ETAG, self.tag.clone());
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-cache"),
        );
        response
    }

    pub(super) fn respond(
        self,
        load: impl FnOnce() -> Result<Response, CaptainError>,
    ) -> Result<Response, CaptainError> {
        match self.not_modified() {
            Some(response) => Ok(response),
            None => Ok(self.attach(load()?)),
        }
    }
}

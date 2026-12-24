//! The REST page's engine call: send one request from a `.http` collection. See `docs/specs/rest.md`.

use serde::{Deserialize, Serialize};

/// `rest.send`: one request from a collection file in `<config>/rest/`, filled in from an environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestSend {
    /// The collection's file name in the rest folder, such as `cc.http`.
    pub file: String,
    /// The file's text as edited but not yet saved; unset reads the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Which request, counted from 0 in file order. Ignored when `name` is set.
    #[serde(default)]
    pub request: usize,
    /// A request by its name (`### Name` or `# @name x`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The environment in `http-client.env.json`; unset uses file variables only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

/// What came back. A secret in what was sent or came back is hidden.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The request's own headers as sent, filled in.
    #[serde(default)]
    pub request_headers: Vec<(String, String)>,
    /// The body as text; a body that is not UTF-8 is shown lossily and `binary` is set.
    pub body: String,
    #[serde(default)]
    pub binary: bool,
    /// Body bytes as received.
    pub size: u64,
    pub elapsed_ms: u64,
    /// The request's label, such as `List cardholders` or `GET {{api}}/x`, unfilled.
    pub request: String,
    /// One of the environment's secrets was in the headers or body, and shows as `••••••`.
    #[serde(default)]
    pub hidden: bool,
}

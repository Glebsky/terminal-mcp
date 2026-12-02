use crate::{files::Files, input::Input};
use mcp_terminal_core::{FILE_LIST, FILE_READ, FILE_STAT, NATIVE_TOOLS, SERVER_NAME, json::Json};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::RequestContext,
};
use serde_json::{Map, Value};
use std::{borrow::Cow, io, sync::Arc};

#[derive(Clone)]
pub struct NativeTools {
    files: Arc<Files>,
    catalog: Arc<Vec<Tool>>,
}

impl NativeTools {
    pub fn new(files: Files) -> io::Result<Self> {
        // The reference is embedded, not read from a mutable file at runtime. A name is advertised only
        // when a Rust handler exists for it and the owner did not switch it off.
        let contract: Vec<Value> =
            serde_json::from_str(include_str!("../../../contracts/tools.json"))?;
        let mut catalog = Vec::new();
        for name in NATIVE_TOOLS {
            if files.workspace().tool(name).is_none() {
                continue;
            }
            let mut matching = contract
                .iter()
                .filter(|tool| tool.get("name").and_then(Value::as_str) == Some(name));
            let mut descriptor = matching
                .next()
                .cloned()
                .ok_or_else(|| io::Error::other("missing native tool descriptor"))?;
            if matching.next().is_some() {
                return Err(io::Error::other("duplicate native tool descriptor"));
            }
            if name == FILE_READ {
                // The one part of a descriptor that follows the owner's settings, as in the TS registration.
                let most = files.max_bytes();
                let length = descriptor
                    .pointer_mut("/inputSchema/properties/length")
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| io::Error::other("unexpected file_read descriptor"))?;
                length.insert("maximum".to_owned(), most.into());
                length.insert(
                    "description".to_owned(),
                    format!("Number of bytes to read (max: {most})").into(),
                );
            }
            catalog.push(serde_json::from_value(descriptor)?);
        }
        Ok(Self {
            files: Arc::new(files),
            catalog: Arc::new(catalog),
        })
    }
}

/// One call from its arguments to the text of the answer: `Ok` is a result, `Err` an error result.
fn answer(
    files: &Files,
    tool: &str,
    arguments: Option<&Map<String, Value>>,
) -> Result<String, String> {
    let mut input = Input::new(tool, arguments);
    let outcome = match tool {
        FILE_STAT => {
            let path = input.text("path");
            input.accept()?;
            files.stat(path)
        }
        FILE_LIST => {
            let path = input.text("path");
            let recursive = input.flag("recursive");
            let most = input.whole("max_entries", true, Some(10_000));
            let offset = input.whole("offset", false, None);
            input.accept()?;
            files.list(path, recursive, most.unwrap_or(500), offset.unwrap_or(0))
        }
        FILE_READ => {
            let path = input.text("path");
            let base64 = input.choice("encoding", &["utf8", "base64"]) == 1;
            let offset = input.whole("offset", false, None);
            let length = input.whole("length", true, Some(files.max_bytes()));
            input.accept()?;
            files.read(path, base64, offset.unwrap_or(0), length)
        }
        // workspace_get_cwd: no tool changes the working directory yet, so it is the root.
        _ => {
            input.accept()?;
            let root = files.workspace().root().to_owned();
            Ok(Json::Map(vec![
                ("cwd", Json::Str(root.clone())),
                ("files_root", Json::Str(root)),
            ]))
        }
    };
    // Results are not logs: whole configured credential values are replaced, nothing else is rewritten.
    let mask = |text: &str| files.workspace().mask(text);
    match outcome {
        Ok(value) => Ok(value.pretty(&mask)),
        Err(message) => Err(Json::Map(vec![("error", Json::Str(message))]).pretty(&mask)),
    }
}

impl ServerHandler for NativeTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        // Every revision this SDK negotiates. A client that asks for an older one keeps it, as with
        // the TS SDK, instead of being answered in a revision it may not know.
        const SUPPORTED: &[ProtocolVersion] = &[
            ProtocolVersion::V_2024_11_05,
            ProtocolVersion::V_2025_03_26,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2026_07_28,
        ];
        Cow::Borrowed(SUPPORTED)
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.catalog.iter().find(|tool| tool.name == name).cloned()
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.catalog.to_vec()))
    }
    async fn call_tool(
        &self,
        args: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tool = self
            .files
            .workspace()
            .tool(&args.name)
            .ok_or_else(|| ErrorData::invalid_params("Unknown or disabled tool", None))?;
        let (files, arguments) = (self.files.clone(), args.arguments);
        // Disk work blocks: keep it off the thread that serves every other request.
        let outcome = tokio::task::spawn_blocking(move || answer(&files, tool, arguments.as_ref()))
            .await
            .map_err(|_| ErrorData::internal_error("The tool stopped unexpectedly", None))?;
        let block = |text: String| vec![ContentBlock::text(text)];
        Ok(match outcome {
            Ok(text) => CallToolResult::success(block(text)),
            Err(text) => CallToolResult::error(block(text)),
        }
        .into())
    }
}

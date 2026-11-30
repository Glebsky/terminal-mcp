//! SPEC-021 protocol fixture, not a product endpoint or an identity provider. Each private duplex
//! channel is bound to one fixture subject before the real rmcp server starts. Identical clientInfo
//! proves names are not used. The owner uses the core boundary directly; no GUI is claimed here.
use mcp_terminal_core::swarm::{Approval, Error, Phase, Plan, Room, Subject, Transfer, WorkId};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    task::JoinHandle,
    time::timeout,
};

const OWNER: Subject = Subject(100);
const A: Subject = Subject(1);
const B: Subject = Subject(2);
const C: Subject = Subject(3);
const LINE: &str = "В шаге 3 нет ссылки";
const BODY: &str = "В шаге 3 нет ссылки\n\nЭтот абзац не отправляли Б.";
const BRIEF: &str = "Проверь шаг 3";
const TOOL: &str = "fixture_room";
type Shared = Arc<Mutex<Room>>;

struct Peer {
    identity: Subject,
    board: Shared,
}
impl Peer {
    fn tool() -> Tool {
        Tool::new(
            TOOL,
            "Private acceptance fixture for text-only room events",
            json!({"type":"object","properties":{"op":{"type":"string"}}})
                .as_object()
                .unwrap()
                .clone(),
        )
    }
    fn perform(&self, v: &Value) -> Result<Value, Error> {
        let me = self.identity; // never read a sender, role or owner from the payload
        let mut r = self.board.lock().unwrap();
        let number = |key: &str| v[key].as_u64().ok_or(Error::Invalid);
        let string = |key: &str| v[key].as_str().ok_or(Error::Invalid);
        match string("op")? {
            "join" => r.join(me)?,
            "assign" => r.assign(me, WorkId(number("id")?), Subject(number("to")?), string("brief")?)?,
            "report" => r.submit(me, WorkId(number("id")?), string("body")?, v["offer"].as_str())?,
            "ack" => r.ack(me, WorkId(number("id")?))?,
            "inbox" => return Ok(Value::Array(r.inbox(me)?.into_iter().map(|item| json!({"id":item.id.0,"brief":item.brief,"origin":item.origin.map(|o| json!({"id":o.source.0,"author":o.author.0,"excerpt":o.excerpt}))})).collect())),
            _ => return Err(Error::Denied),
        }
        Ok(json!("ok"))
    }
}
impl ServerHandler for Peer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("private-room-fixture", "1"))
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        (name == TOOL).then(Self::tool)
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(vec![Self::tool()]))
    }
    async fn call_tool(
        &self,
        call: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if call.name != TOOL {
            return Err(ErrorData::invalid_params("unknown tool", None));
        }
        let result = self.perform(&Value::Object(call.arguments.unwrap_or_default()));
        let text = |v: Value| vec![ContentBlock::text(v.to_string())];
        Ok(match result {
            Ok(v) => CallToolResult::success(text(v)),
            Err(_) => CallToolResult::error(text(json!("refused"))),
        }
        .into())
    }
}

/// Independent JSON-RPC clients speak the actual negotiated MCP revision over private streams.
struct Client {
    io: BufReader<DuplexStream>,
    seq: u64,
    server: JoinHandle<()>,
}
impl Client {
    async fn connect(board: &Shared, identity: Subject) -> Self {
        let (client, transport) = duplex(64 * 1024);
        let peer = Peer {
            identity,
            board: Arc::clone(board),
        };
        let server = tokio::spawn(async move {
            let running = peer.serve(transport).await.unwrap();
            running.waiting().await.unwrap();
        });
        let mut c = Self {
            io: BufReader::new(client),
            seq: 0,
            server,
        };
        let init = c.rpc("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"same-name","version":"1"}})).await;
        assert_eq!(init["protocolVersion"], "2025-11-25");
        c.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        assert_eq!(
            c.rpc("tools/list", json!({})).await["tools"][0]["name"],
            TOOL
        );
        c
    }
    async fn send(&mut self, value: Value) {
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(b'\n');
        self.io.get_mut().write_all(&bytes).await.unwrap();
    }
    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.seq += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params}))
            .await;
        timeout(Duration::from_secs(5), async {
            loop {
                let mut line = String::new();
                assert!(
                    self.io.read_line(&mut line).await.unwrap() > 0,
                    "unexpected EOF"
                );
                let v: Value = serde_json::from_str(&line).unwrap();
                if v.get("id") == Some(&json!(self.seq)) {
                    assert!(v.get("error").is_none(), "{v}");
                    return v["result"].clone();
                }
            }
        })
        .await
        .expect("finite fixture RPC")
    }
    async fn call(&mut self, args: Value) -> Result<Value, ()> {
        let r = self
            .rpc("tools/call", json!({"name":TOOL,"arguments":args}))
            .await;
        if r["isError"] == true {
            return Err(());
        }
        Ok(serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap())
    }
    async fn stop(self) {
        let Self { io, server, .. } = self;
        drop(io);
        timeout(Duration::from_secs(5), server)
            .await
            .expect("server did not stop on EOF")
            .unwrap();
    }
}
async fn scenario(mode: Approval) {
    let board = Arc::new(Mutex::new(
        Room::open(OWNER, A, "Проверить инструкцию").unwrap(),
    ));
    board.lock().unwrap().invite(OWNER, B, "QA").unwrap();
    let (mut a, mut b, mut c) = tokio::join!(
        Client::connect(&board, A),
        Client::connect(&board, B),
        Client::connect(&board, C)
    );
    a.call(json!({"op":"join"})).await.unwrap();
    b.call(json!({"op":"join"})).await.unwrap();
    assert!(c.call(json!({"op":"join"})).await.is_err());
    assert!(c.call(json!({"op":"inbox","actor":B.0})).await.is_err());
    assert!(
        b.call(json!({"op":"assign","id":1,"to":B.0,"brief":"not coordinator"}))
            .await
            .is_err()
    );
    a.call(json!({"op":"assign","id":1,"to":A.0,"brief":"Исходное поручение"}))
        .await
        .unwrap();
    let grant = Plan {
        source: WorkId(1),
        next: WorkId(2),
        recipient: B,
        brief: BRIEF,
        excerpt: LINE,
    };
    let offered = (mode == Approval::ExactOffer).then_some(LINE);
    if mode == Approval::ExactOffer {
        assert_eq!(
            board.lock().unwrap().handoff(OWNER, grant, mode),
            Ok(Transfer::Waiting)
        );
    }
    assert_eq!(b.call(json!({"op":"inbox"})).await, Ok(json!([])));
    let submit = json!({"op":"report","id":1,"body":BODY,"offer":offered});
    a.call(submit.clone()).await.unwrap();
    if mode == Approval::ReviewNow {
        assert_eq!(b.call(json!({"op":"inbox"})).await, Ok(json!([])));
        assert_eq!(
            board.lock().unwrap().handoff(OWNER, grant, mode),
            Ok(Transfer::Delivered)
        );
    }
    b.stop().await;
    let mut b = Client::connect(&board, B).await;
    b.call(json!({"op":"join"})).await.unwrap();
    a.call(submit).await.unwrap();
    assert_eq!(
        board.lock().unwrap().handoff(OWNER, grant, mode),
        Ok(Transfer::Delivered)
    );
    let actual = b.call(json!({"op":"inbox"})).await.unwrap();
    assert_eq!(
        actual,
        json!([{"id":2,"brief":BRIEF,"origin":{"id":1,"author":A.0,"excerpt":LINE}}])
    );
    assert!(c.call(json!({"op":"inbox"})).await.is_err());
    b.call(json!({"op":"ack","id":2})).await.unwrap();
    let snapshot = board.lock().unwrap().overview(OWNER).unwrap();
    assert!(
        snapshot
            .tasks
            .iter()
            .any(|s| s.id == WorkId(1) && s.phase == Phase::Reported)
    );
    assert!(
        snapshot
            .tasks
            .iter()
            .any(|s| s.id == WorkId(2) && s.phase == Phase::Received)
    );
    board.lock().unwrap().close(OWNER).unwrap();
    assert!(
        a.call(json!({"op":"report","id":1,"body":BODY}))
            .await
            .is_err()
    );
    tokio::join!(a.stop(), b.stop(), c.stop());
}
#[tokio::test]
async fn private_mcp_manual_handoff() {
    scenario(Approval::ReviewNow).await;
}
#[tokio::test]
async fn private_mcp_preapproved_handoff() {
    scenario(Approval::ExactOffer).await;
}

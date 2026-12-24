//! Drives the `zree-mcp` binary over stdio the way an MCP client would.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Client {
    fn start(vault: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_zree-mcp"))
            .arg(vault)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn zree-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Client { child, stdin, stdout }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not json: {e}: {line}"))
    }

    fn call(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        self.send(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }));
        self.recv()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The text payload of a successful tools/call, parsed back from JSON.
fn text_of(response: &Value) -> Value {
    assert_eq!(response["result"]["isError"], false, "{response}");
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Formosa様 230721.md"),
        "@お客様打合せ @Formosa様\n- 事前準備\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("AI活用.md"),
        "# AI活用\n\nAI の話。\n## 小見出し\n",
    )
    .unwrap();
    dir
}

#[test]
fn handshake_declares_tools_and_ping() {
    let dir = fixture();
    let mut client = Client::start(dir.path());

    client.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }
    }));
    let hello = client.recv();
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    assert!(hello["result"]["capabilities"]["tools"].is_object());
    assert_eq!(hello["result"]["serverInfo"]["name"], "zree");

    // notifications get no reply: the next line must be the ping response
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    client.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }));
    let pong = client.recv();
    assert_eq!(pong["id"], 2);
    assert_eq!(pong["result"], json!({}));

    client.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }));
    let list = client.recv();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["search_notes", "list_notes", "read_note", "outline", "list_tags", "suggest_tags"]
    );
}

#[test]
fn reads_notes_tags_and_suggestions() {
    let dir = fixture();
    let mut client = Client::start(dir.path());

    let found = text_of(&client.call(1, "search_notes", json!({ "query": "AI" })));
    assert_eq!(found["count"], 1);
    assert_eq!(found["notes"][0]["id"], "AI活用.md");

    // the .md suffix is optional
    let note = text_of(&client.call(2, "read_note", json!({ "id": "AI活用" })));
    assert_eq!(note["title"], "AI活用");
    assert!(note["body"].as_str().unwrap().contains("## 小見出し"));

    let tags = text_of(&client.call(3, "list_tags", json!({})));
    let tag_names: Vec<&str> = tags["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["tag"].as_str().unwrap())
        .collect();
    assert!(tag_names.contains(&"お客様打合せ"));
    assert!(tag_names.contains(&"Formosa様"));

    let outline = text_of(&client.call(4, "outline", json!({ "id": "AI活用" })));
    let headings: Vec<&str> = outline["headings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["text"].as_str().unwrap())
        .collect();
    assert_eq!(headings, ["AI活用", "小見出し"]);

    // the suggestion rules travel with the server
    let suggestions = text_of(&client.call(5, "suggest_tags", json!({ "id": "AI活用" })));
    assert!(suggestions["suggestions"].is_array());
}

#[test]
fn reports_errors_as_tool_results_and_protocol_errors_as_jsonrpc() {
    let dir = fixture();
    let mut client = Client::start(dir.path());

    let missing = client.call(1, "read_note", json!({ "id": "ない" }));
    assert_eq!(missing["result"]["isError"], true);
    assert!(missing["result"]["content"][0]["text"].as_str().unwrap().contains("note not found"));

    let unknown = client.call(2, "no_such_tool", json!({}));
    assert_eq!(unknown["result"]["isError"], true);

    client.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "nope" }));
    assert_eq!(client.recv()["error"]["code"], -32601);


    // malformed JSON: an error rather than a crash
    writeln!(client.stdin, "{{not json").unwrap();
    client.stdin.flush().unwrap();
    assert_eq!(client.recv()["error"]["code"], -32700);

    // still serving afterwards
    client.send(json!({ "jsonrpc": "2.0", "id": 5, "method": "ping" }));
    assert_eq!(client.recv()["result"], json!({}));
}

#[test]
fn sees_notes_added_after_the_server_started() {
    let dir = fixture();
    let mut client = Client::start(dir.path());

    let before = text_of(&client.call(1, "list_notes", json!({})));
    assert_eq!(before["count"], 2);

    std::fs::write(dir.path().join("あとから.md"), "@新規\n本文\n").unwrap();

    let after = text_of(&client.call(2, "list_notes", json!({})));
    assert_eq!(after["count"], 3, "the index is rebuilt when the vault changes");
    let found = text_of(&client.call(3, "search_notes", json!({ "query": "あとから" })));
    assert_eq!(found["notes"][0]["id"], "あとから.md");
}

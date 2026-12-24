//! Local MCP server for a Zree vault.
//!
//!     zree-mcp <vault>                  # read-only (or ZREE_VAULT=<vault>)
//!     zree-mcp --allow-write <vault>    # also create/append/update notes and add tags
//!
//! Speaks MCP over stdio (newline-delimited JSON-RPC). Read tools are always on; write
//! tools are hidden and refused unless started with `--allow-write` (or ZREE_MCP_WRITE=1).
//! Writes keep the author's layout (the tag line stays first) and never delete a note.
//!
//! Wire it up in an MCP client, e.g. Claude Desktop or Claude Code:
//!
//!     { "mcpServers": { "zree": {
//!         "command": "/Applications/Zree.app/Contents/MacOS/zree-mcp",
//!         "args": ["/path/to/vault"] } } }
//!
//! stdout is the protocol; diagnostics go to stderr.

use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use zree_core::search::Index;
use zree_core::suggest;
use zree_core::SortOrder;
use zree_core::vault::{NoteMeta, Vault};

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL: &str = "2025-06-18";

struct Server {
    root: String,
    vault: Vault,
    index: Index,
    /// (notes, total bytes, newest mtime) — the vault changed when this moves
    signature: (usize, u64, i64),
    allow_write: bool,
}

impl Server {
    fn open(root: String, allow_write: bool) -> Result<Self, String> {
        let vault = Vault::open(&root).map_err(|e| format!("cannot open {root}: {e}"))?;
        let index = Index::build(&vault).map_err(|e| format!("cannot index {root}: {e}"))?;
        let signature = signature(&vault)?;
        Ok(Server { root, vault, index, signature, allow_write })
    }

    /// Rebuild immediately after a write so the next tool sees it.
    fn reload(&mut self) -> Result<(), String> {
        self.index = Index::build(&self.vault).map_err(|e| e.to_string())?;
        self.signature = signature(&self.vault)?;
        Ok(())
    }

    /// Rebuild the index when files were written behind our back (the app edits, a pull).
    fn fresh_index(&mut self) -> Result<&Index, String> {
        let now = signature(&self.vault)?;
        if now != self.signature {
            self.index = Index::build(&self.vault).map_err(|e| e.to_string())?;
            self.signature = now;
        }
        Ok(&self.index)
    }

    fn read_body(&mut self, id: &str) -> Result<(NoteMeta, String), String> {
        let id = resolve_id(&self.vault, id)?;
        let meta = {
            let index = self.fresh_index()?;
            index
                .entries
                .iter()
                .find(|e| e.meta.id == id)
                .map(|e| e.meta.clone())
                .ok_or_else(|| format!("note not found: {id}"))?
        };
        let body = self.vault.read(&id).map_err(|e| e.to_string())?;
        Ok((meta, body))
    }
}

fn signature(vault: &Vault) -> Result<(usize, u64, i64), String> {
    let notes = vault.list().map_err(|e| e.to_string())?;
    Ok((
        notes.len(),
        notes.iter().map(|n| n.bytes).sum(),
        notes.iter().map(|n| n.mtime_ms).max().unwrap_or(0),
    ))
}

/// `foo` and `foo.md` name the same note; anything else passes through.
fn resolve_id(vault: &Vault, id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("id is required".into());
    }
    let candidate = if id.ends_with(".md") { id.to_string() } else { format!("{id}.md") };
    if vault.path_of(&candidate).map(|p| p.exists()).unwrap_or(false) {
        return Ok(candidate);
    }
    if vault.path_of(id).map(|p| p.exists()).unwrap_or(false) {
        return Ok(id.to_string());
    }
    Err(format!("note not found: {id}"))
}

fn iso(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(ms).single() {
        Some(t) => t.format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        None => String::new(),
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn arg_usize(args: &Value, key: &str, default: usize, max: usize) -> usize {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, max))
        .unwrap_or(default)
}

fn arg_offset(args: &Value, key: &str) -> usize {
    args.get(key).and_then(Value::as_u64).unwrap_or(0) as usize
}

fn write_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "create_note",
            "description": "Create a new note. The title becomes the file name (sanitised); without one it is dated 'Untitled YYMMDD-HHMM'. A collision gets a ' 2' suffix.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string", "description": "Markdown body; tags go on the first line as @tag" }
                }
            }
        }),
        json!({
            "name": "append_note",
            "description": "Append text to the end of a note, adding a newline first if needed. The note's existing content is left alone.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["id", "text"]
            }
        }),
        json!({
            "name": "update_note",
            "description": "Replace a note's whole body. Pass `base_body` (the body you read) to refuse the write if the note changed since; omit it only when you mean to overwrite.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "body": { "type": "string" },
                    "base_body": { "type": "string", "description": "the body previously returned by read_note" }
                },
                "required": ["id", "body"]
            }
        }),
        json!({
            "name": "rename_note",
            "description": "Rename a note (its title is its file name). Refuses to overwrite an existing note; returns the new id, which replaces the old one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string", "description": "new title without .md" }
                },
                "required": ["id", "title"]
            }
        }),
        json!({
            "name": "apply_tags",
            "description": "Add tags to a note's first line, keeping its layout and trailing spaces. Existing tags are never removed or rewritten; tags already present are skipped.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["id", "tags"]
            }
        }),
    ]
}

fn read_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "search_notes",
            "description": "Search notes by text and/or tags. Matching is NFKC-normalised substring (Japanese has no word boundaries); every term must match. Empty query with no tags lists everything.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "words to look for in title and body" },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "only notes carrying all of these tags (with or without @)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 }
                }
            }
        }),
        json!({
            "name": "list_notes",
            "description": "List notes in a given order.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sort": { "type": "string", "enum": ["updated", "created", "title"], "default": "updated" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 50 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 }
                }
            }
        }),
        json!({
            "name": "read_note",
            "description": "Read one note: full Markdown body, tags and timestamps. `id` is the vault-relative path; the .md suffix is optional.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }
        }),
        json!({
            "name": "outline",
            "description": "Headings of a note, as an outline.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }
        }),
        json!({
            "name": "list_tags",
            "description": "Tags in the vault with the number of notes carrying each, most used first.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "suggest_tags",
            "description": "Tag suggestions for a note, from the vault's own structure (title words, customer names, sibling notes, co-occurrence). tier 1 is the measured high-precision set; nothing is applied.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 6 }
                },
                "required": ["id"]
            }
        }),
    ]
}

fn tool_definitions(allow_write: bool) -> Value {
    let mut tools = read_tool_definitions();
    if allow_write {
        tools.extend(write_tool_definitions());
    }
    Value::Array(tools)
}

fn call_tool(server: &mut Server, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "create_note" | "append_note" | "update_note" | "rename_note" | "apply_tags" => {
            if !server.allow_write {
                return Err(
                    "write tools are disabled: start zree-mcp with --allow-write (or ZREE_MCP_WRITE=1)"
                        .into(),
                );
            }
            call_write_tool(server, name, args)
        }
        "search_notes" => {
            let query = arg_str(args, "query").unwrap_or("");
            let tags: Vec<String> = args
                .get("tags")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let limit = arg_usize(args, "limit", 20, 200);
            let index = server.fresh_index()?;
            let hits: Vec<Value> = index
                .search(query, &tags, limit)
                .into_iter()
                .map(|h| {
                    json!({
                        "id": h.id,
                        "title": h.title,
                        "snippet": h.snippet,
                        "tags": h.tags,
                        "updatedAt": iso(h.mtime_ms),
                        "createdAt": iso(h.created_ms),
                    })
                })
                .collect();
            Ok(json!({ "root": server.root, "count": hits.len(), "notes": hits }))
        }
        "list_notes" => {
            let sort = match arg_str(args, "sort").unwrap_or("updated") {
                "created" => SortOrder::CreatedDesc,
                "title" => SortOrder::TitleAsc,
                "updated" => SortOrder::UpdatedDesc,
                other => return Err(format!("unknown sort: {other} (updated | created | title)")),
            };
            let limit = arg_usize(args, "limit", 50, 500);
            let offset = arg_offset(args, "offset");
            let index = server.fresh_index()?;
            let rows: Vec<Value> = index
                .list_rows(sort)
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|h| {
                    json!({
                        "id": h.id,
                        "title": h.title,
                        "tags": h.tags,
                        "updatedAt": iso(h.mtime_ms),
                        "createdAt": iso(h.created_ms),
                    })
                })
                .collect();
            Ok(json!({ "count": rows.len(), "notes": rows }))
        }
        "read_note" => {
            let id = arg_str(args, "id").ok_or("id is required")?;
            let (meta, body) = server.read_body(id)?;
            Ok(json!({
                "id": meta.id,
                "title": meta.title,
                "tags": meta.tags,
                "updatedAt": iso(meta.mtime_ms),
                "createdAt": iso(meta.created_ms),
                "bytes": meta.bytes,
                "body": body,
            }))
        }
        "outline" => {
            let id = arg_str(args, "id").ok_or("id is required")?;
            let (meta, body) = server.read_body(id)?;
            let headings: Vec<Value> = zree_core::markdown::parse_blocks(&body)
                .into_iter()
                .filter_map(|block| match block {
                    zree_core::markdown::Block::Heading { level, text, line } => {
                        Some(json!({ "level": level, "text": text, "line": line }))
                    }
                    _ => None,
                })
                .collect();
            Ok(json!({ "id": meta.id, "title": meta.title, "headings": headings }))
        }
        "list_tags" => {
            let tags: Vec<Value> = server
                .fresh_index()?
                .tags()
                .into_iter()
                .map(|t| json!({ "tag": t.tag, "count": t.count }))
                .collect();
            Ok(json!({ "count": tags.len(), "tags": tags }))
        }
        "suggest_tags" => {
            let id = arg_str(args, "id").ok_or("id is required")?;
            let id = resolve_id(&server.vault, id)?;
            let limit = arg_usize(args, "limit", 6, 20);
            let index = server.fresh_index()?;
            if !index.entries.iter().any(|e| e.meta.id == id) {
                return Err(format!("note not found: {id}"));
            }
            let list: Vec<Value> = suggest::suggest_for(index, &id, limit)
                .into_iter()
                .map(|s| {
                    json!({
                        "tag": s.tag,
                        "tier": s.tier,
                        "score": s.score,
                        "reasons": s.reasons.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
                    })
                })
                .collect();
            Ok(json!({ "id": id, "suggestions": list }))
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

fn call_write_tool(server: &mut Server, name: &str, args: &Value) -> Result<Value, String> {
    let result = match name {
        "create_note" => {
            let title = arg_str(args, "title");
            let body = arg_str(args, "body").unwrap_or("");
            let meta = server.vault.create(title, body).map_err(|e| e.to_string())?;
            json!({
                "id": meta.id,
                "title": meta.title,
                "bytes": meta.bytes,
                "updatedAt": iso(meta.mtime_ms),
            })
        }
        "append_note" => {
            let id = resolve_id(&server.vault, arg_str(args, "id").ok_or("id is required")?)?;
            let text = arg_str(args, "text").ok_or("text is required")?;
            let current = server.vault.read(&id).map_err(|e| e.to_string())?;
            let mut next = current;
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            next.push_str(text);
            let meta = server.vault.write(&id, &next).map_err(|e| e.to_string())?;
            json!({
                "id": meta.id,
                "title": meta.title,
                "bytes": meta.bytes,
                "updatedAt": iso(meta.mtime_ms),
            })
        }
        "update_note" => {
            let id = resolve_id(&server.vault, arg_str(args, "id").ok_or("id is required")?)?;
            let body = arg_str(args, "body").ok_or("body is required")?;
            let current = server.vault.read(&id).map_err(|e| e.to_string())?;
            if let Some(base) = arg_str(args, "base_body") {
                if base != current {
                    return Err(format!(
                        "{id} changed since base_body was read; call read_note and retry with the current body"
                    ));
                }
            }
            let meta = server.vault.write(&id, body).map_err(|e| e.to_string())?;
            json!({
                "id": meta.id,
                "title": meta.title,
                "tags": meta.tags,
                "bytes": meta.bytes,
                "updatedAt": iso(meta.mtime_ms),
            })
        }
        "rename_note" => {
            let id = resolve_id(&server.vault, arg_str(args, "id").ok_or("id is required")?)?;
            let title = arg_str(args, "title").ok_or("title is required")?;
            let meta = server.vault.rename(&id, title).map_err(|e| e.to_string())?;
            json!({
                "id": meta.id,
                "previous_id": id,
                "renamed": meta.id != id,
                "title": meta.title,
                "tags": meta.tags,
                "updatedAt": iso(meta.mtime_ms),
            })
        }
        "apply_tags" => {
            let id = resolve_id(&server.vault, arg_str(args, "id").ok_or("id is required")?)?;
            let tags: Vec<String> = args
                .get("tags")
                .and_then(Value::as_array)
                .ok_or("tags must be an array of strings")?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let current = server.vault.read(&id).map_err(|e| e.to_string())?;
            let updated = suggest::insert_tags(&current, &tags);
            let changed = updated != current;
            let meta = if changed {
                server.vault.write(&id, &updated).map_err(|e| e.to_string())?
            } else {
                let index = server.fresh_index()?;
                index
                    .entries
                    .iter()
                    .find(|e| e.meta.id == id)
                    .map(|e| e.meta.clone())
                    .ok_or_else(|| format!("note not found: {id}"))?
            };
            json!({
                "id": meta.id,
                "changed": changed,
                "tags": meta.tags,
                "updatedAt": iso(meta.mtime_ms),
            })
        }
        other => return Err(format!("unknown tool: {other}")),
    };
    server.reload()?;
    Ok(result)
}

fn handle(server: &mut Server, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);

    // notifications carry no id and get no reply
    if id.is_none() {
        return None;
    }
    let reply = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result }));
    let error = |code: i64, message: String| {
        Some(json!({ "jsonrpc": "2.0", "id": id.clone(), "error": { "code": code, "message": message } }))
    };

    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(DEFAULT_PROTOCOL);
            let version = if PROTOCOL_VERSIONS.contains(&asked) { asked } else { DEFAULT_PROTOCOL };
            reply(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "zree", "version": env!("CARGO_PKG_VERSION") },
                "instructions": if server.allow_write {
                    format!(
                        "Access to the Zree vault at {}. Search with search_notes, then read_note; \
                         list_tags and suggest_tags show the tagging. Write tools are enabled: prefer \
                         apply_tags over rewriting a body, append_note over update_note, and pass \
                         base_body to update_note when you do rewrite. Nothing deletes a note.",
                        server.root
                    )
                } else {
                    format!(
                        "Read-only access to the Zree vault at {}. Search with search_notes, then read_note; \
                         list_tags and suggest_tags show the tagging. Nothing here modifies notes.",
                        server.root
                    )
                },
            }))
        }
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({ "tools": tool_definitions(server.allow_write) })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match call_tool(server, name, &args) {
                Ok(value) => {
                    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                    reply(json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": false,
                    }))
                }
                Err(message) => reply(json!({
                    "content": [{ "type": "text", "text": message }],
                    "isError": true,
                })),
            }
        }
        other => error(-32601, format!("method not found: {other}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("usage: zree-mcp [--allow-write] <vault>   (or ZREE_VAULT=<vault>)");
        eprintln!("MCP server over stdio for a Zree vault. Read tools only, unless --allow-write");
        eprintln!("(or ZREE_MCP_WRITE=1) enables create_note / append_note / update_note / apply_tags.");
        std::process::exit(0);
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    let allow_write = args.iter().any(|a| a == "--allow-write")
        || std::env::var("ZREE_MCP_WRITE").map(|v| v == "1" || v == "true").unwrap_or(false);
    let root = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .cloned()
        .or_else(|| std::env::var("ZREE_VAULT").ok())
        .unwrap_or_else(|| {
            eprintln!("usage: zree-mcp [--allow-write] <vault>   (or ZREE_VAULT=<vault>)");
            std::process::exit(2);
        });

    let mut server = match Server::open(root, allow_write) {
        Ok(s) => s,
        Err(message) => {
            eprintln!("zree-mcp: {message}");
            std::process::exit(1);
        }
    };

    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                let _ = writeln!(stdout, "{response}");
                let _ = stdout.flush();
                continue;
            }
        };
        if let Some(response) = handle(&mut server, &request) {
            let _ = writeln!(stdout, "{response}");
            let _ = stdout.flush();
        }
    }
}

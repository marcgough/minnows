//! Computer Access for the Electron app, in a process of its own.
//!
//! The app starts it with `--dir <settings folder>` and talks to it one JSON
//! object per line. Asked on standard input:
//!     {"id": 1, "cmd": "status", "args": {}}
//! Answered on standard output:
//!     {"id": 1, "ok": true, "result": {...}}   or   {"id": 1, "ok": false, "error": "..."}
//! Told without asking, when the approval question should show or hide:
//!     {"event": "approval", "show": true}
//!
//! Only the app that started it can reach it: there is no network or file
//! interface for these commands. When the app goes away its input closes and
//! this process ends, taking Computer Access down with it.

use std::path::PathBuf;
use std::sync::Arc;

use minnows_core::{Screenshots, State};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

fn text(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("missing {key}"))
}

fn flag(args: &Value, key: &str) -> Result<bool, String> {
    args.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("missing {key}"))
}

fn number(args: &Value, key: &str) -> Result<u64, String> {
    args.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing {key}"))
}

fn view<T: serde::Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|err| err.to_string())
}

async fn run(state: &State, cmd: &str, args: &Value) -> Result<Value, String> {
    match cmd {
        "status" => view(state.status().await),
        "lights" => view(state.lights().await),
        "set_enabled" => view(state.set_enabled(flag(args, "enabled")?).await?),
        "add_folder" => view(state.add_folder(PathBuf::from(text(args, "path")?)).await?),
        "remove_folder" => view(state.remove_folder(text(args, "name")?).await?),
        "set_writable" => view(
            state
                .set_writable(text(args, "name")?, text(args, "mode")?)
                .await?,
        ),
        "add_key" => view(state.add_key(text(args, "pasted")?).await?),
        "remove_key" => view(state.remove_key(text(args, "fingerprint")?).await?),
        "add_command" => view(
            state
                .add_command(
                    text(args, "name")?,
                    text(args, "folder")?,
                    text(args, "line")?,
                    flag(args, "extraArgs")?,
                    number(args, "tier")?.min(2) as u8,
                )
                .await?,
        ),
        "remove_command" => view(state.remove_command(text(args, "name")?).await?),
        "set_command_tier" => view(
            state
                .set_command_tier(text(args, "name")?, number(args, "tier")?.min(2) as u8)
                .await?,
        ),
        "set_screenshots" => {
            let mode: Screenshots =
                serde_json::from_value(args.get("mode").cloned().ok_or("missing mode")?)
                    .map_err(|_| "not a choice".to_string())?;
            view(state.set_screenshots(mode).await?)
        }
        "set_every_time" => view(state.set_every_time(flag(args, "everyTime")?).await?),
        "forget_session" => view(state.forget_session().await),
        "log_file" => view(state.log_file().display().to_string()),
        "tailscale_installed" => view(minnows_core::tailscale_installed()),
        "pending" => view(state.pending()),
        "answer" => {
            state.answer(number(args, "id")?, &text(args, "answer")?);
            Ok(Value::Null)
        }
        "deny_current" => {
            state.deny_current();
            Ok(Value::Null)
        }
        _ => Err("not available".to_string()),
    }
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = match (args.next().as_deref(), args.next()) {
        (Some("--dir"), Some(dir)) => PathBuf::from(dir),
        _ => {
            eprintln!("usage: minnows-core --dir <settings folder>");
            std::process::exit(2);
        }
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!("minnows-core: cannot use {}: {err}", dir.display());
        std::process::exit(1);
    }

    // Everything written to standard output goes through one writer, so
    // answers and events never interleave mid-line.
    let (out, mut lines) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = lines.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err()
                || stdout.write_all(b"\n").await.is_err()
                || stdout.flush().await.is_err()
            {
                break;
            }
        }
    });

    let events = out.clone();
    let state: Arc<State> = State::new(dir, move |show| {
        let _ = events.send(json!({ "event": "approval", "show": show }).to_string());
    });
    state.start().await;

    let mut input = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = input.next_line().await {
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let cmd = request
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let args = request.get("args").cloned().unwrap_or(Value::Null);
        let state = state.clone();
        let out = out.clone();
        // Each request runs on its own, so a slow one (a folder being shared
        // while a question waits) does not hold up the rest.
        tokio::spawn(async move {
            let reply = match run(&state, &cmd, &args).await {
                Ok(result) => json!({ "id": id, "ok": true, "result": result }),
                Err(error) => json!({ "id": id, "ok": false, "error": error }),
            };
            let _ = out.send(reply.to_string());
        });
    }
    // The app has gone: stop sharing.
    std::process::exit(0);
}

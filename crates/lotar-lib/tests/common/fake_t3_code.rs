//! A fake T3 Code server for a test's fake `t3` script. harnessmux 0.6.1 starts a thread through T3 Code's MCP tool
//! `t3_thread_launch`, not `t3 thread start` (DEV-1096), and 0.6.2 looks up a thread whose id wasn't saved with
//! `t3_thread_list`, not `t3 thread list` (HARN-87, DEV-1232); this server signs harnessmux in (the script's
//! `auth pairing create` makes the code) and hands the launch to the script's `thread start <project> --title <title> -`
//! with the message on stdin, and the list to its `thread list`, so each test keeps its fake thread behaviour in its
//! script.

use std::collections::HashMap;
use std::io::{BufRead as _, Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

type WsHandler = Box<dyn Fn(TcpStream) + Send + Sync>;

/// The running fake server.
pub struct FakeT3Code {
    pub origin: String,
    ws: Arc<Mutex<Option<WsHandler>>>,
}

impl FakeT3Code {
    /// Starts the server for `script` with one project at `project`, and names it in
    /// `<t3_home>/userdata/server-runtime.json`.
    ///
    /// - `t3_thread_launch` runs the script's `thread start` and answers with the thread its stderr names
    ///   (`Thread <id>`), as soon as it names it, while the script runs on; a script that ends without naming one
    ///   fails the call with its stderr. A repeated `clientRequestId` gets the same thread.
    /// - `t3_thread_send` runs the script's `thread send <id> -` with the message on stdin.
    /// - `t3_thread_read` of the view `activity` answers with what the script's `thread activity <id>` prints, the run's
    ///   activity items, and fails when it prints nothing.
    /// - `t3_thread_list` answers with the threads the script's `thread list --project <project> --json` prints, and
    ///   fails with its stderr when it fails or prints no JSON list.
    /// - `t3_project_list` lists the project.
    /// - Any other tool (`t3_thread_read` of the messages among them) fails, so harnessmux reads threads with
    ///   `t3 thread show`, and
    ///   the `events/stream` subscription is refused, so it polls.
    /// - `GET /ws` goes to the handler [`Self::serve_ws`] sets, else answers 404.
    pub fn start(script: &Path, t3_home: &Path, project: &Path) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        std::fs::create_dir_all(t3_home.join("userdata")).unwrap();
        std::fs::write(t3_home.join("userdata/server-runtime.json"), serde_json::json!({"version": 1, "origin": origin}).to_string()).unwrap();
        let ws: Arc<Mutex<Option<WsHandler>>> = Arc::default();
        let server = Server { script: script.to_path_buf(), project: std::fs::canonicalize(project).unwrap(), launched: Arc::default(), ws: Arc::clone(&ws) };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                std::thread::spawn(move || server.answer(stream));
            }
        });
        Self { origin, ws }
    }

    /// Hands each `GET /ws` connection to `handler`.
    pub fn serve_ws(&self, handler: impl Fn(TcpStream) + Send + Sync + 'static) {
        *self.ws.lock().unwrap() = Some(Box::new(handler));
    }
}

#[derive(Clone)]
struct Server {
    script: PathBuf,
    project: PathBuf,
    /// The thread of each launch's `clientRequestId`.
    launched: Arc<Mutex<HashMap<String, String>>>,
    ws: Arc<Mutex<Option<WsHandler>>>,
}

impl Server {
    fn answer(&self, mut stream: TcpStream) {
        let mut head = [0; 7];
        if stream.peek(&mut head).is_ok_and(|read| read == head.len()) && &head == b"GET /ws" {
            if let Some(handler) = self.ws.lock().unwrap().as_ref() {
                handler(stream);
                return;
            }
            let _ = write!(stream, "HTTP/1.1 404 X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            return;
        }
        let Ok(clone) = stream.try_clone() else { return };
        let mut reader = std::io::BufReader::new(clone);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() {
            return;
        }
        let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_string();
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let (status, answer) = match path.as_str() {
            "/oauth/mcp/register" => (201, serde_json::json!({"client_id": "c1"}).to_string()),
            "/oauth/mcp/decision" => (200, serde_json::json!({"redirectTo": "http://127.0.0.1/callback?code=ac1&state=s"}).to_string()),
            "/oauth/mcp/token" => (200, serde_json::json!({"access_token": "tok-1", "token_type": "Bearer", "expires_in": 2_592_000}).to_string()),
            "/mcp" if body.get("id").is_none() => (202, String::new()),
            "/mcp" => (200, self.rpc(&body).to_string()),
            _ => (404, String::new()),
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nmcp-session-id: s1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
            answer.len()
        );
    }

    fn rpc(&self, request: &serde_json::Value) -> serde_json::Value {
        let id = &request["id"];
        let result = match request["method"].as_str() {
            Some("initialize") => serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
            Some("tools/call") => {
                let (tool, arguments) = (request["params"]["name"].as_str().unwrap_or_default(), &request["params"]["arguments"]);
                match self.tool(tool, arguments) {
                    Ok(content) => {
                        serde_json::json!({"content": [{"type": "text", "text": content.to_string()}], "structuredContent": content, "isError": false})
                    }
                    Err(error) => serde_json::json!({"content": [{"type": "text", "text": error}], "isError": true}),
                }
            }
            _ => return serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not in the fake T3 Code server"}}),
        };
        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
    }

    fn tool(&self, tool: &str, arguments: &serde_json::Value) -> Result<serde_json::Value, String> {
        let message = arguments["message"].as_str().unwrap_or_default();
        match tool {
            "t3_project_list" => Ok(serde_json::json!({"projects": [{"id": "p1", "workspaceRoot": self.project}], "nextCursor": null})),
            "t3_thread_launch" => {
                let request = arguments["clientRequestId"].as_str().unwrap_or_default().to_string();
                let mut launched = self.launched.lock().unwrap();
                let thread = match launched.get(&request) {
                    Some(thread) => thread.clone(),
                    None => {
                        let title = arguments["title"].as_str().unwrap_or_default();
                        let project = self.project.display().to_string();
                        let thread = self.start_thread(&["thread", "start", &project, "--title", title, "-"], message)?;
                        launched.insert(request, thread.clone());
                        thread
                    }
                };
                Ok(serde_json::json!({"threadId": thread, "link": format!("https://app.t3.codes/threads/env/{thread}")}))
            }
            "t3_thread_send" => {
                let thread = arguments["threadId"].as_str().unwrap_or_default();
                let output = self.run(&["thread", "send", thread, "-"], message)?.wait_with_output().map_err(|error| error.to_string())?;
                match output.status.success() {
                    true => Ok(serde_json::json!({"threadId": thread})),
                    false => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
                }
            }
            "t3_thread_list" => {
                let project = self.project.display().to_string();
                let output =
                    Command::new(&self.script).args(["thread", "list", "--project", &project, "--json"]).output().map_err(|error| error.to_string())?;
                match serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    Ok(threads) if output.status.success() && threads.is_array() => Ok(serde_json::json!({"threads": threads, "nextCursor": null})),
                    _ => Err(format!("thread list: {}", String::from_utf8_lossy(&output.stderr).trim())),
                }
            }
            "t3_thread_read" if arguments["view"] == "activity" => {
                let thread = arguments["threadId"].as_str().unwrap_or_default();
                let output = Command::new(&self.script).args(["thread", "activity", thread]).output().map_err(|error| error.to_string())?;
                serde_json::from_slice(&output.stdout).map_err(|_| format!("no activity for {thread}"))
            }
            _ => Err(format!("{tool} is not in the fake T3 Code server")),
        }
    }

    fn run(&self, args: &[&str], stdin: &str) -> Result<std::process::Child, String> {
        let mut child = Command::new(&self.script)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(stdin.as_bytes());
        }
        Ok(child)
    }

    /// The thread `Thread <id>` on the script's stderr names, as soon as it does; the script runs on.
    fn start_thread(&self, args: &[&str], message: &str) -> Result<String, String> {
        let mut child = self.run(args, message)?;
        let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
        let mut text = String::new();
        loop {
            let mut line = String::new();
            if stderr.read_line(&mut line).unwrap_or(0) == 0 {
                let _ = child.wait();
                return Err(text.trim().to_string());
            }
            if let Some(thread) = line.trim().strip_prefix("Thread ") {
                let thread = thread.to_string();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut stderr, &mut std::io::sink());
                    let _ = child.wait();
                });
                return Ok(thread);
            }
            text.push_str(&line);
        }
    }
}

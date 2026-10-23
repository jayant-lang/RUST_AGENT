use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::collections::VecDeque;
use serde_json::json;

#[derive(Clone, Debug)]
struct LogEntry {
    timestamp: String,
    command: String,
    output: String,
}

struct AgentState {
    logs: VecDeque<LogEntry>,
    history: VecDeque<String>,
    mode: String, // "automatic" or "manual"
}

impl AgentState {
    fn new() -> Self {
        AgentState {
            logs: VecDeque::new(),
            history: VecDeque::new(),
            mode: "automatic".to_string(),
        }
    }
    fn add_log(&mut self, command: &str, output: &str) {
        let timestamp = timestamp_str();
        let entry = LogEntry {
            timestamp: timestamp.clone(),
            command: command.to_string(),
            output: output.to_string(),
        };
        self.logs.push_back(entry);
        if self.logs.len() > 100 { self.logs.pop_front(); }
        let hist_entry = format!("[{}] {}", timestamp, command);
        self.history.push_back(hist_entry);
        if self.history.len() > 100 { self.history.pop_front(); }
    }
}

fn timestamp_str() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => {
            let secs = d.as_secs();
            let hours = (secs % 86400) / 3600;
            let mins = (secs % 3600) / 60;
            let s = secs % 60;
            format!("{:02}:{:02}:{:02}", hours, mins, s)
        }
        Err(_) => "00:00:00".to_string(),
    }
}

fn send_json_response<W: Write>(stream: &mut W, json: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        json.len(),
        json
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let search = format!("\"{}\":\"", key);
    let start = json.find(&search)? + search.len();
    let rest = &json[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn main() {
    let state = Arc::new(Mutex::new(AgentState::new()));
    let listener = TcpListener::bind("127.0.0.1:9090").expect("Failed to bind port 9090");
    println!("Agent listening on http://localhost:9090");

    for stream in listener.incoming() {
        let state = state.clone();
        std::thread::spawn(move || {
            if let Ok(mut stream) = stream {
                let mut buf = [0; 8192];
                if let Ok(n) = stream.read(&mut buf) {
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let request_line = req.lines().next().unwrap_or("");

                    if request_line.starts_with("OPTIONS") {
                        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: 0\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                        return;
                    }

                    // --- MODE ENDPOINTS ---
                    if request_line.contains("GET /mode") {
                        let st = state.lock().unwrap();
                        let json = json!({ "mode": st.mode }).to_string();
                        send_json_response(&mut stream, &json);
                    } else if request_line.contains("POST /mode") {
                        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let new_mode = extract_json_string(body, "mode").unwrap_or_default();
                        if new_mode == "automatic" || new_mode == "manual" {
                            let mut st = state.lock().unwrap();
                            st.mode = new_mode.clone();
                            let json = json!({ "status": "ok", "mode": st.mode }).to_string();
                            send_json_response(&mut stream, &json);
                        } else {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"Invalid mode\"}");
                        }
                    }
                    // --- LOGS ---
else if request_line.contains("GET /logs") {
    let st = state.lock().unwrap();
    let logs_json = st.logs
        .iter()
        .map(|e| format!("[{}] {} -> {}", e.timestamp, e.command, e.output.replace('\n', " ")))
        .collect::<Vec<_>>();
    let json = serde_json::json!({ "logs": logs_json }).to_string();
    send_json_response(&mut stream, &json);
}
                    // --- HISTORY ---
                    else if request_line.contains("GET /history") {
                        let st = state.lock().unwrap();
                        let hist_json = st.history.iter().cloned().collect::<Vec<_>>();
                        let json = json!({ "history": hist_json }).to_string();
                        send_json_response(&mut stream, &json);
                    }
                    // --- SCAN, INSTALL, ROLLBACK, VERIFY, ETC. ---
                    // (Add your other endpoints here as before)
                    else {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\n\r\nNot found";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                }
            }
        });
    }
}

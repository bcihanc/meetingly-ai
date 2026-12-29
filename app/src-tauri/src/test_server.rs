//! A local AI endpoint for the tests: it records every request body and answers with the replies it was given.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

pub enum Reply {
    /// The assistant's answer: JSON, or server-sent events when the request asks to stream.
    Text(&'static str),
    /// The same, when the model had no more room and stopped in the middle.
    Cut(&'static str),
    /// The same, in these pieces when the request asks to stream.
    Pieces(&'static [&'static str]),
    Status(u16),
    /// This answer as it is, with this status.
    Body(u16, &'static str),
    /// An error with this code whose message repeats the request, as some servers write them.
    Echo(u16, &'static str),
    /// The same with the whole request in the message.
    EchoAll(u16),
    Redirect(String),
    /// Takes the request and says nothing until the client gives up.
    Never,
}

pub struct TestServer {
    /// The API address to save as an own endpoint; ends in /v1.
    pub url: String,
    requests: Arc<Mutex<Vec<String>>>,
    authorizations: Arc<Mutex<Vec<String>>>,
}

impl TestServer {
    /// Each request takes the next reply; the last one repeats.
    pub fn start(replies: Vec<Reply>) -> TestServer {
        assert!(!replies.is_empty(), "a test server needs a reply");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
        let url = format!("http://{}/v1", listener.local_addr().expect("local address"));
        let requests: Arc<Mutex<Vec<String>>> = Default::default();
        let replies = Arc::new(replies);
        let seen = requests.clone();
        let authorizations: Arc<Mutex<Vec<String>>> = Default::default();
        let keys = authorizations.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (seen, keys, replies) = (seen.clone(), keys.clone(), replies.clone());
                std::thread::spawn(move || serve(stream, &seen, &keys, &replies));
            }
        });
        TestServer { url, requests, authorizations }
    }

    /// The bodies received so far, oldest first.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// The Authorization header of each request, in the same order; empty when it had none.
    pub fn authorizations(&self) -> Vec<String> {
        self.authorizations.lock().unwrap().clone()
    }
}

/// Answers the requests of one connection, one request per connection (`Connection: close`).
fn serve(stream: TcpStream, seen: &Mutex<Vec<String>>, keys: &Mutex<Vec<String>>, replies: &[Reply]) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    let mut authorization = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorization = value.trim().to_string();
            }
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let body = String::from_utf8_lossy(&body).into_owned();
    let index = {
        let mut seen = seen.lock().unwrap();
        seen.push(body.clone());
        keys.lock().unwrap().push(authorization);
        (seen.len() - 1).min(replies.len() - 1)
    };
    let written = |pieces: &[&str], why: &str| {
        if body.contains(r#""stream":true"#) {
            let events = pieces.iter().map(|text| serde_json::json!({ "choices": [{ "delta": { "content": text }, "finish_reason": null }] }));
            let events = events.chain([serde_json::json!({ "choices": [{ "delta": {}, "finish_reason": why }] })]);
            let events: String = events.map(|event| format!("data: {event}\n\n")).collect();
            return (200, "Content-Type: text/event-stream\r\n".to_string(), format!("{events}data: [DONE]\n\n"));
        }
        let answer = serde_json::json!({ "choices": [{ "message": { "content": pieces.concat() }, "finish_reason": why }], "usage": { "total_tokens": 1 } });
        (200, "Content-Type: application/json\r\n".to_string(), answer.to_string())
    };
    let (status, headers, payload) = match &replies[index] {
        Reply::Text(text) => written(&[text], "stop"),
        Reply::Cut(text) => written(&[text], "length"),
        Reply::Pieces(pieces) => written(pieces, "stop"),
        Reply::Status(code) => (*code, "Content-Type: application/json\r\n".to_string(), r#"{"error":{"message":"test status"}}"#.to_string()),
        Reply::Body(status, text) => (*status, "Content-Type: application/json\r\n".to_string(), text.to_string()),
        Reply::Echo(status, code) => (*status, "Content-Type: application/json\r\n".to_string(), serde_json::json!({ "error": { "code": code, "message": asked(&body) } }).to_string()),
        Reply::EchoAll(status) => (*status, "Content-Type: application/json\r\n".to_string(), serde_json::json!({ "error": { "message": format!("cannot read {body}") } }).to_string()),
        Reply::Redirect(to) => (307, format!("Location: {to}\r\n"), String::new()),
        Reply::Never => {
            let _ = reader.read(&mut [0]);
            return;
        }
    };
    let response = format!("HTTP/1.1 {status} Test\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
    let _ = reader.into_inner().write_all(response.as_bytes());
}

/// The last message of a request; of one with a picture its text.
fn asked(body: &str) -> String {
    let body: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let Some(last) = body["messages"].as_array().and_then(|m| m.last()) else { return String::new() };
    last["content"].as_str().or(last["content"][0]["text"].as_str()).unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn records_large_bodies_and_replies_in_order() {
        let target = TestServer::start(vec![Reply::Text("there")]);
        let server = TestServer::start(vec![Reply::Status(400), Reply::Redirect(format!("{}/chat/completions", target.url)), Reply::Text("last")]);
        let http = reqwest::Client::new();
        let post = |body: String| http.post(format!("{}/chat/completions", server.url)).body(body).send();

        let long = "x".repeat(300_000);
        assert_eq!(post(long.clone()).await.unwrap().status(), 400);
        assert_eq!(post("moved".into()).await.unwrap().text().await.unwrap().matches("there").count(), 1);
        assert!(post("third".into()).await.unwrap().text().await.unwrap().contains("last"));
        assert!(post(r#"{"stream":true}"#.into()).await.unwrap().text().await.unwrap().starts_with("data: "));

        assert_eq!(server.requests(), vec![long, "moved".into(), "third".into(), r#"{"stream":true}"#.into()]);
        assert_eq!(target.requests(), vec!["moved".to_string()]);
    }
}

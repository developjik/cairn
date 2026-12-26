//! Isolated, opt-in Pi 1.11.0 sessions. No direct credential or model API access.
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

pub const PROVIDERS: [(&str, &str); 3] = [
    ("Codex", "openai-codex"),
    ("Copilot", "github-copilot"),
    ("Kimi Code", "kimi-coding"),
];
pub const VERSION: &str = "1.11.0";
pub type Cancel = Arc<AtomicBool>;
type Answer<T> = Result<T, &'static str>;

pub fn profile(id: &str) -> Option<PathBuf> {
    crate::store::folder().map(|dir| dir.join("pi").join(id))
}
pub fn login(id: &str) -> Option<String> {
    let dir = profile(id)?;
    let quoted = dir.to_str()?.replace('\'', "'\"'\"'");
    Some(format!("pi --agent-dir '{quoted}' auth login {id}"))
}
fn command(dir: &Path) -> Answer<Command> {
    let home = env::var_os("HOME").ok_or("홈 폴더가 없습니다.")?;
    let mut paths = vec![
        PathBuf::from(&home).join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(original) = env::var_os("PATH") {
        paths.extend(env::split_paths(&original).filter(|p| p.is_absolute()));
    }
    let exe = paths
        .iter()
        .map(|d| d.join("pi"))
        .find(|p| p.is_file())
        .ok_or("Pi 실행 파일을 찾을 수 없습니다.")?;
    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .env("HOME", home)
        .env(
            "PATH",
            env::join_paths(paths).map_err(|_| "실행 경로가 올바르지 않습니다.")?,
        )
        .env("PI_OFFLINE", "1")
        .env("LANG", "en_US.UTF-8")
        .current_dir(dir)
        .arg("--agent-dir")
        .arg(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn oauth_ok(meta: &Value, id: &str) -> bool {
    meta["status"] == "ready" && meta["provider"] == id && meta["authType"] == "oauth"
}

fn check(dir: &Path, id: &str) -> Answer<()> {
    fs::create_dir_all(dir).map_err(|_| "앱 전용 연결 폴더를 만들 수 없습니다.")?;
    for name in [
        "models.json",
        "SYSTEM.md",
        "APPEND_SYSTEM.md",
        ".pi",
        "AGENTS.md",
        "extensions",
    ] {
        if dir.join(name).exists() {
            return Err("이 연결에 사용자 설정이 있습니다. 비어 있는 앱 전용 연결을 사용하세요.");
        }
    }
    let version = command(dir)?
        .arg("--version")
        .output()
        .map_err(|_| "Pi 버전을 확인할 수 없습니다.")?;
    if !version.status.success() || String::from_utf8_lossy(&version.stdout).trim() != VERSION {
        return Err("Pi 1.11.0에서만 검증한 실험입니다. 연결을 중지했습니다.");
    }
    let status = command(dir)?
        .args(["auth", "check", "--provider", id, "--json", "--no-refresh"])
        .output()
        .map_err(|_| "Pi 인증 상태를 확인할 수 없습니다.")?;
    let data = serde_json::from_slice::<Value>(&status.stdout).unwrap_or(Value::Null);
    if !status.status.success() || !oauth_ok(&data, id) {
        return Err("이 구독의 앱 전용 계정 로그인이 필요합니다. 일반 API 키로 대체하지 않습니다.");
    }
    Ok(())
}

struct Rpc {
    process: Child,
    messages: Receiver<Value>,
    until: Instant,
    cancel: Cancel,
}
impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Rpc {
    fn launch(dir: &Path, cancel: Cancel) -> Answer<Self> {
        let mut process = command(dir)?
            .args([
                "--mode",
                "rpc",
                "--no-session",
                "--no-approve",
                "--no-tools",
                "--no-extensions",
                "--no-mcp",
                "--no-skills",
                "--no-prompt-templates",
                "--no-context-files",
                "--no-themes",
                "--offline",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| "Pi를 열 수 없습니다.")?;
        let stdout = process.stdout.take().expect("piped stdout");
        let (tx, messages) = mpsc::sync_channel(128);
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str::<Value>(&line)
                    && tx.send(value).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            process,
            messages,
            until: Instant::now() + Duration::from_secs(90),
            cancel,
        })
    }
    fn active(&self) -> Answer<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("요청을 취소했습니다.");
        }
        if Instant::now() > self.until {
            return Err("응답 시간이 초과됐습니다. 자동 재요청하지 않습니다.");
        }
        Ok(())
    }
    fn next(&self) -> Answer<Value> {
        loop {
            self.active()?;
            match self.messages.recv_timeout(Duration::from_millis(150)) {
                Ok(v) => return Ok(v),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("Pi 연결이 끊겼습니다."),
            }
        }
    }
    fn send(&mut self, request: &Value) -> Answer<()> {
        self.active()?;
        let input = self.process.stdin.as_mut().ok_or("Pi 입력이 닫혔습니다.")?;
        writeln!(input, "{request}")
            .and_then(|_| input.flush())
            .map_err(|_| "Pi 요청에 실패했습니다.")
    }
    fn call(&mut self, mut request: Value) -> Answer<Value> {
        let cmd = request["type"].clone();
        request["id"] = cmd.clone();
        self.send(&request)?;
        loop {
            let e = self.next()?;
            if e["type"] == "response" && e["id"] == cmd && e["command"] == cmd {
                if e["success"] != true {
                    return Err("Pi가 요청을 거절했습니다. 연결과 사용 권한을 확인하세요.");
                }
                return Ok(e["data"].clone());
            }
        }
    }
    fn explain(&mut self, id: &str, model: &str, prompt: &str) -> Answer<String> {
        self.call(json!({"type":"set_auto_retry","enabled":false}))?;
        self.call(json!({"type":"set_model","provider":id,"modelId":model}))?;
        let state = self.call(json!({"type":"get_state"}))?;
        if state["model"]["provider"] != id
            || state["model"]["id"] != model
            || state["messageCount"] != 0
        {
            return Err(
                "계정 경로 또는 모델이 다르거나 이전 대화가 남아 있어 전송하지 않았습니다.",
            );
        }
        self.send(&json!({"type":"prompt","id":"explain","message":prompt}))?;
        let mut run = Run::default();
        loop {
            let event = self.next()?;
            if let Some(answer) = run.accept(&event, id, model)? {
                return Ok(answer);
            }
        }
    }
}

#[derive(Default)]
struct Run {
    started: bool,
    settled: bool,
    answer: Option<String>,
}

impl Run {
    fn accept(&mut self, e: &Value, id: &str, model: &str) -> Answer<Option<String>> {
        match e["type"].as_str() {
            Some("response") if e["id"] == "explain" => {
                if e["success"] != true || e["data"]["disposition"] != "started" {
                    return Err("질문이 시작되지 않았습니다.");
                }
                self.started = true;
            }
            Some("message_end") if e["message"]["role"] == "assistant" => {
                let m = &e["message"];
                if m["stopReason"] != "stop" || m["provider"] != id || m["model"] != model {
                    return Err("선택한 모델의 정상 응답이 없습니다. 인증과 한도를 확인하세요.");
                }
                let body = m["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v["type"] == "text")
                    .filter_map(|v| v["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !body.trim().is_empty() {
                    self.answer = Some(body);
                }
            }
            Some("agent_settled") => {
                if e["aborted"] == true {
                    return Err("요청이 중단됐습니다.");
                }
                self.settled = true;
            }
            Some("tool_execution_start" | "auto_retry_start") => {
                return Err("허용하지 않은 도구 호출이나 재시도를 중지했습니다.");
            }
            _ => {}
        }
        if self.started && self.settled {
            return self
                .answer
                .take()
                .map(Some)
                .ok_or("완성된 설명을 받지 못했습니다.");
        }
        Ok(None)
    }
}

pub enum Reply {
    Models(Vec<String>),
    Text(String),
}
pub fn request(index: usize, selected: Option<(String, String)>, cancel: Cancel) -> Answer<Reply> {
    let (_, id) = PROVIDERS[index];
    let dir = profile(id).ok_or("연결 위치를 찾지 못했습니다.")?;
    check(&dir, id)?;
    let mut rpc = Rpc::launch(&dir, cancel)?;
    let list = rpc.call(json!({"type":"get_available_models"}))?;
    let mut models: Vec<String> = list["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["provider"] == id)
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect();
    models.sort();
    models.dedup();
    if models.is_empty() {
        return Err("이 계정에서 확인된 모델이 없습니다.");
    }
    if let Some((model, prompt)) = selected {
        if !models.contains(&model) {
            return Err("모델 권한이 바뀌었습니다. 목록을 다시 확인하세요.");
        }
        rpc.explain(id, &model, &prompt).map(Reply::Text)
    } else {
        Ok(Reply::Models(models))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_keys_and_other_accounts() {
        let mut meta = json!({"status":"ready","provider":"openai-codex","authType":"api_key"});
        assert!(!oauth_ok(&meta, "openai-codex"));
        meta["authType"] = json!("oauth");
        assert!(!oauth_ok(&meta, "github-copilot"));
        assert!(oauth_ok(&meta, "openai-codex"));
    }
    #[test]
    fn acceptance_is_not_completion() {
        let mut r = Run::default();
        let mut accept = |e: Value| r.accept(&e, "openai-codex", "sample");
        assert_eq!(accept(json!({"type":"response","id":"explain","success":true,"data":{"disposition":"started"}})).unwrap(),None);
        assert_eq!(accept(json!({"type":"message_end","message":{"role":"assistant","provider":"openai-codex","model":"sample","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"답변"}],"stopReason":"stop"}})).unwrap(),None);
        assert_eq!(accept(json!({"type":"agent_end"})).unwrap(), None);
        assert_eq!(
            accept(json!({"type":"agent_settled","aborted":false})).unwrap(),
            Some("답변".into())
        );
    }
    #[test]
    fn cancelled_or_substituted_model_is_not_an_answer() {
        let mut r = Run::default();
        assert!(
            r.accept(&json!({"type":"agent_settled","aborted":true}), "a", "b")
                .is_err()
        );
        assert!(r.accept(&json!({"type":"message_end","message":{"role":"assistant","provider":"a","model":"wrong","stopReason":"stop"}}),"a","b").is_err());
    }
    #[test]
    #[ignore = "Requires Pi 1.11.0 and a throwaway HOME. No subscription or prompt."]
    fn empty_profile() {
        let dir = std::env::temp_dir().join(format!(
            "ks-rpc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        assert!(check(&dir, "openai-codex").unwrap_err().contains("로그인"));
        let mut rpc = Rpc::launch(&dir, Arc::new(AtomicBool::new(false))).unwrap();
        let state = rpc.call(json!({"type":"get_state"})).unwrap();
        assert_eq!(state["messageCount"], 0);
        let mut list = rpc.call(json!({"type":"get_available_models"})).unwrap();
        assert!(list["models"].take().as_array().is_some());
        drop(rpc);
        fs::remove_dir_all(dir).unwrap();
    }
}

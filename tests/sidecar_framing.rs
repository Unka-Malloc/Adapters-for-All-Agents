//! The sidecar's ingress framing contract: a host→sidecar line over the
//! 1 MiB bound, or a malformed one, ends the link. `docs/sidecar-protocol.md`
//! is the authority; this test drives the real binary so prose cannot drift
//! from behaviour.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

const FIXTURE: &str = env!("CARGO_BIN_EXE_a4aa");
const WAIT_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
const INGRESS_LIMIT: usize = 1024 * 1024;

struct Serve {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Serve {
    async fn start() -> Self {
        let mut child = tokio::process::Command::new(FIXTURE)
            .arg("serve")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn a4aa serve");
        let stdin = child.stdin.take().expect("sidecar stdin");
        let stdout = BufReader::new(child.stdout.take().expect("sidecar stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    async fn write(&mut self, bytes: &[u8]) {
        self.stdin.write_all(bytes).await.expect("write to sidecar");
        self.stdin.flush().await.expect("flush sidecar stdin");
    }

    async fn read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        match tokio::time::timeout(WAIT_BUDGET, self.stdout.read_line(&mut line)).await {
            Ok(Ok(0)) | Ok(Err(_)) => None,
            Ok(Ok(_)) => Some(line),
            Err(_) => panic!("sidecar did not settle the link within the budget"),
        }
    }

    async fn ping(&mut self, id: u64) {
        self.write(
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping","params":{{}}}}"#).as_bytes(),
        )
        .await;
        self.write(b"\n").await;
        let reply = self.read_line().await.expect("ping reply");
        let value: serde_json::Value = serde_json::from_str(&reply).expect("ping JSON");
        assert_eq!(value["id"], id);
        assert_eq!(value["result"]["protocol"], "a4aa.v1");
    }

    async fn expect_closed_and_exit(mut self) {
        // A follow-up valid request cannot be served: the reader has stopped.
        // The sidecar may already have closed the pipe, so a broken write is
        // itself evidence of the terminal path.
        let follow_up = b"{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"ping\",\"params\":{}}\n";
        let _ = self.stdin.write_all(follow_up).await;
        let _ = self.stdin.flush().await;
        assert_eq!(
            self.read_line().await,
            None,
            "sidecar must close stdout, not answer after a bad ingress line"
        );
        let status = tokio::time::timeout(WAIT_BUDGET, self.child.wait())
            .await
            .expect("sidecar exits after cleanup")
            .expect("sidecar wait");
        assert!(status.success(), "cleanup exits cleanly: {status}");
    }
}

#[tokio::test]
async fn malformed_ingress_line_tears_down_the_sidecar() {
    let mut serve = Serve::start().await;
    serve.ping(1).await;
    serve
        .write(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\n")
        .await;
    serve.expect_closed_and_exit().await;
}

#[tokio::test]
async fn oversized_valid_ingress_line_tears_down_the_sidecar() {
    let mut serve = Serve::start().await;
    serve.ping(1).await;
    // A syntactically valid request still exceeds the bound; framing is
    // decided before dispatch, so it is not a command that can be answered.
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "ping",
        "params": {"pad": "x".repeat(INGRESS_LIMIT + 1)},
    })
    .to_string();
    assert!(payload.len() > INGRESS_LIMIT);
    serve.write(payload.as_bytes()).await;
    serve.write(b"\n").await;
    serve.expect_closed_and_exit().await;
}

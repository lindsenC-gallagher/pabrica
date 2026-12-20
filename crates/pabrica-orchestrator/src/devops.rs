//! `devops.*` commands: read-only Kubernetes and CloudWatch calls, run off the engine loop.

use std::sync::{Arc, LazyLock};

use pabrica_config::Config;
use pabrica_core::{Command, EngineError, ErrorCode, Reply, Timestamp};
use pabrica_integrations::devops::Devops;

/// One set of clients for the app's life, so kube and AWS connections are reused.
static DEVOPS: LazyLock<Devops> = LazyLock::new(Devops::default);

type ReplyTx = flume::Sender<Result<Reply, EngineError>>;

/// True for the commands [`spawn`] answers.
pub fn handles(c: &Command) -> bool {
    matches!(
        c,
        Command::DevopsPods { .. }
            | Command::DevopsPod { .. }
            | Command::DevopsLogsQuery(_)
            | Command::DevopsTrace { .. }
    )
}

/// Answers a `devops.*` command on its own task; calls can take many seconds.
pub fn spawn(command: Command, config: Arc<Config>, now: Timestamp, reply: ReplyTx) {
    tokio::spawn(async move {
        let _ = reply.send(run(&DEVOPS, command, &config, now).await);
    });
}

pub async fn run(
    d: &Devops,
    command: Command,
    config: &Config,
    now: Timestamp,
) -> Result<Reply, EngineError> {
    let cfg = &config.devops;
    let failed = |e: String| EngineError::new(ErrorCode::Remote, e);
    match command {
        Command::DevopsPods { filter } => Ok(Reply::Pods(Box::new(d.pods(cfg, &filter).await))),
        Command::DevopsPod {
            context,
            namespace,
            name,
            tail,
        } => {
            d.check_context(cfg, &context)
                .await
                .map_err(|e| EngineError::new(ErrorCode::Forbidden, e))?;
            d.pod(&context, &namespace, &name, tail)
                .await
                .map(|p| Reply::Pod(Box::new(p)))
                .map_err(failed)
        }
        Command::DevopsLogsQuery(q) => d
            .query(cfg, &q, now)
            .await
            .map(|r| Reply::Logs(Box::new(r)))
            .map_err(failed),
        Command::DevopsTrace { id, query } => d
            .trace(cfg, &id, &query, now)
            .await
            .map(|r| Reply::Logs(Box::new(r)))
            .map_err(failed),
        other => Err(EngineError::unsupported(other.method())),
    }
}

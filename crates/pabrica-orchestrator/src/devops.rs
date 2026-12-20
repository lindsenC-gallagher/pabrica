//! `devops.*` commands: read-only Kubernetes and AWS calls, run off the engine loop.

use std::sync::Arc;

use pabrica_config::Config;
use pabrica_core::{
    Command, EngineError, ErrorCode, HealthState, IntegrationHealth, ProviderId, Reply, Timestamp,
};
use pabrica_integrations::devops::{Check, Devops};

type ReplyTx = flume::Sender<Result<Reply, EngineError>>;

/// True for the commands [`spawn`] answers.
pub fn handles(c: &Command) -> bool {
    matches!(
        c,
        Command::DevopsPods { .. }
            | Command::DevopsPod { .. }
            | Command::DevopsLogsQuery(_)
            | Command::DevopsTrace { .. }
            | Command::DevopsAws { .. }
            | Command::DevopsResources { .. }
            | Command::DevopsPodLogs { .. }
    )
}

/// Answers a `devops.*` command on its own task; calls can take many seconds. `checked` gets
/// the health of each cluster and source the call touched, for the status bar lights.
pub fn spawn(
    devops: Arc<Devops>,
    command: Command,
    config: Arc<Config>,
    now: Timestamp,
    reply: ReplyTx,
    checked: impl FnOnce(Vec<IntegrationHealth>) + Send + 'static,
) {
    tokio::spawn(async move {
        let _ = reply.send(run(&devops, command, &config, now).await);
        let health = health_of(devops.take_checks(), now);
        if !health.is_empty() {
            checked(health);
        }
    });
}

/// One health line per cluster or source; any failure in the batch wins over a success.
pub fn health_of(checks: Vec<Check>, now: Timestamp) -> Vec<IntegrationHealth> {
    let mut out: Vec<IntegrationHealth> = Vec::new();
    for c in checks {
        let id = ProviderId::from(c.id.as_str());
        let failed = c.error.is_some();
        if let Some(h) = out.iter_mut().find(|h| h.id == id) {
            if failed && h.message.is_none() {
                h.state = HealthState::Unreachable;
                h.message = c.error;
            }
            continue;
        }
        out.push(IntegrationHealth {
            id,
            state: if failed {
                HealthState::Unreachable
            } else {
                HealthState::Connected
            },
            identity: None,
            last_poll: Some(now),
            rate: None,
            message: c.error,
        });
    }
    out
}

pub async fn run(
    d: &Devops,
    command: Command,
    config: &Config,
    now: Timestamp,
) -> Result<Reply, EngineError> {
    // Regions become targets of their own (`integration/US`), so lookups by name and the lights see each.
    let cfg = &config.devops.by_region();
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
            d.pod(cfg, &context, &namespace, &name, tail)
                .await
                .map(|p| Reply::Pod(Box::new(p)))
        }
        Command::DevopsLogsQuery(q) => d
            .query(cfg, &q, now)
            .await
            .map(|r| Reply::Logs(Box::new(r))),
        Command::DevopsTrace { id, query } => d
            .trace(cfg, &id, &query, now)
            .await
            .map(|r| Reply::Logs(Box::new(r))),
        Command::DevopsAws { env } => d.aws(cfg, &env).await.map(|s| Reply::Aws(Box::new(s))),
        Command::DevopsResources { kind, filter } => Ok(Reply::Resources(Box::new(
            d.resources(cfg, kind, &filter).await,
        ))),
        Command::DevopsPodLogs {
            context,
            namespace,
            name,
            container,
            since,
            tail,
        } => {
            d.check_context(cfg, &context)
                .await
                .map_err(|e| EngineError::new(ErrorCode::Forbidden, e))?;
            d.pod_logs(
                cfg,
                (&context, &namespace, &name),
                container.as_deref(),
                since,
                tail.min(5000),
            )
            .await
            .map(|l| Reply::PodLogs(Box::new(l)))
        }
        other => Err(EngineError::unsupported(other.method())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_in_the_batch_wins_and_each_target_gets_one_line() {
        let now = chrono::Utc::now();
        let c = |id: &str, e: Option<&str>| Check {
            id: id.into(),
            error: e.map(Into::into),
        };
        let h = health_of(
            vec![
                c("aws:staging", None),
                c("aws:staging", Some("expired")),
                c("k8s:integration", None),
            ],
            now,
        );
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].state, HealthState::Unreachable);
        assert_eq!(h[0].message.as_deref(), Some("expired"));
        assert_eq!(h[1].state, HealthState::Connected);
        assert!(health_of(Vec::new(), now).is_empty());
    }
}

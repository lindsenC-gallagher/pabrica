//! `lsp.*`: the Files tab's language servers, run here so the window only talks to the engine.

use super::*;

/// Why a row never gets a language server (E5 in DECISIONS).
pub(super) const UNTRUSTED: &str = "Code navigation is off: this is someone else's code, and a language server can run code from the repo.";

impl Core {
    pub(super) fn lsp(&self, command: Command, reply: ReplyTx) {
        use Command::*;
        let row_id = match &command {
            LspOpen { row, .. }
            | LspChange { row, .. }
            | LspClose { row, .. }
            | LspRequest { row, .. }
            | LspStop { row } => row.clone(),
            _ => return,
        };
        let hub = self.lsp.clone();
        if let LspStop { row } = &command {
            hub.stop(row);
            let _ = reply.send(Ok(Reply::Ok));
            return;
        }
        let row = match self.state.row(&row_id) {
            Ok(r) => r.clone(),
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if self.state.untrusted(&row) {
            let r = match command {
                LspOpen { .. } => Ok(Reply::LspStatus(LspStatus {
                    server: None,
                    note: Some(UNTRUSTED.into()),
                })),
                LspChange { .. } | LspClose { .. } => Ok(Reply::Ok),
                _ => Err(EngineError::new(ErrorCode::Rule, UNTRUSTED)),
            };
            let _ = reply.send(r);
            return;
        }
        match command {
            LspChange {
                path,
                version,
                text,
                ..
            } => {
                hub.change(&row_id, &path, version, text);
                let _ = reply.send(Ok(Reply::Ok));
            }
            LspClose { path, .. } => {
                hub.close(&row_id, &path);
                let _ = reply.send(Ok(Reply::Ok));
            }
            LspOpen { path, text, .. } => {
                if let Err(e) = self.state.not_while_removing(&row_id) {
                    let _ = reply.send(Err(e));
                    return;
                }
                let (deps, lock) = (self.deps.clone(), self.setup_lock.clone());
                tokio::spawn(async move {
                    if hub.root(&row_id).is_none() {
                        let cfg = deps.config.current();
                        let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
                        let ws = {
                            let _g = lock.lock().await;
                            deps.workspaces
                                .ensure(&row, repo.as_ref(), false, None)
                                .await
                        };
                        match ws {
                            Ok(w) => {
                                hub.set_root(&row_id, w.path);
                                hub.set_container(&row_id, repo.is_some_and(|r| r.devcontainer));
                            }
                            Err(e) => {
                                let _ = reply.send(Ok(Reply::LspStatus(LspStatus {
                                    server: None,
                                    note: Some(format!("The row's folder is not ready: {e}")),
                                })));
                                return;
                            }
                        }
                    }
                    let status = hub.open(&row_id, &path, text).await;
                    let _ = reply.send(Ok(Reply::LspStatus(status)));
                });
            }
            LspRequest {
                path,
                method,
                params,
                ..
            } => {
                tokio::spawn(async move {
                    let r = hub
                        .request(&row_id, &path, &method, params)
                        .await
                        .map(Reply::LspResult)
                        .map_err(|e| EngineError::new(ErrorCode::Rule, e));
                    let _ = reply.send(r);
                });
            }
            _ => {}
        }
    }
}

//! [`KubeApi`] over kube-rs and the user's kubeconfig. Only list, get and log reads.

use std::collections::HashMap;

use async_trait::async_trait;
use k8s_openapi::api::core::v1::{Event as K8sEvent, Pod as K8sPod};
use kube::api::{Api, ListParams, LogParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use tokio::sync::Mutex;

use super::KubeApi;

/// One client per kubeconfig context, made on first use.
#[derive(Default)]
pub struct KubeClients {
    clients: Mutex<HashMap<String, Client>>,
}

impl KubeClients {
    async fn client(&self, context: &str) -> Result<Client, String> {
        let mut map = self.clients.lock().await;
        if let Some(c) = map.get(context) {
            return Ok(c.clone());
        }
        let opts = KubeConfigOptions {
            context: Some(context.to_owned()),
            ..Default::default()
        };
        let config = Config::from_kubeconfig(&opts)
            .await
            .map_err(|e| format!("could not read the kubeconfig for {context}: {e}"))?;
        let client = Client::try_from(config).map_err(|e| e.to_string())?;
        map.insert(context.to_owned(), client.clone());
        Ok(client)
    }
}

fn pods_api(client: Client, namespace: Option<&str>) -> Api<K8sPod> {
    match namespace {
        Some(ns) => Api::namespaced(client, ns),
        None => Api::all(client),
    }
}

#[async_trait]
impl KubeApi for KubeClients {
    async fn current_context(&self) -> Result<String, String> {
        let cfg = Kubeconfig::read().map_err(|e| format!("could not read the kubeconfig: {e}"))?;
        cfg.current_context
            .ok_or_else(|| "the kubeconfig has no current context".to_owned())
    }

    async fn pods(
        &self,
        context: &str,
        namespace: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Vec<K8sPod>, String> {
        let api = pods_api(self.client(context).await?, namespace);
        let mut lp = ListParams::default();
        if let Some(s) = selector.filter(|s| !s.trim().is_empty()) {
            lp = lp.labels(s.trim());
        }
        api.list(&lp)
            .await
            .map(|l| l.items)
            .map_err(|e| e.to_string())
    }

    async fn pod(&self, context: &str, namespace: &str, name: &str) -> Result<K8sPod, String> {
        pods_api(self.client(context).await?, Some(namespace))
            .get(name)
            .await
            .map_err(|e| e.to_string())
    }

    async fn events(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
    ) -> Result<Vec<K8sEvent>, String> {
        let api: Api<K8sEvent> = Api::namespaced(self.client(context).await?, namespace);
        let lp = ListParams::default().fields(&format!("involvedObject.name={name}"));
        api.list(&lp)
            .await
            .map(|l| l.items)
            .map_err(|e| e.to_string())
    }

    async fn logs(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
        container: &str,
        tail: u32,
    ) -> Result<String, String> {
        let lp = LogParams {
            container: Some(container.to_owned()),
            tail_lines: Some(i64::from(tail.max(1))),
            ..Default::default()
        };
        pods_api(self.client(context).await?, Some(namespace))
            .logs(name, &lp)
            .await
            .map_err(|e| e.to_string())
    }
}

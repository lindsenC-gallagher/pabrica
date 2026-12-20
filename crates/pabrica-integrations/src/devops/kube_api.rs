//! [`KubeApi`] over kube-rs and the user's kubeconfig. Only list, get and log reads.

use std::collections::HashMap;

use async_trait::async_trait;
use k8s_openapi::api::core::v1::{Event as K8sEvent, Pod as K8sPod};
use kube::api::{Api, ListParams, LogParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use tokio::sync::Mutex;

use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::Service;
use k8s_openapi::api::networking::v1::Ingress;
use pabrica_core::{KubeKind, Timestamp};

use super::{KubeApi, KubeObjects};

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
        if context.trim().is_empty() {
            return Err(
                "An environment in devops.environments has a blank Kubernetes context".into(),
            );
        }
        let file = Kubeconfig::read().map_err(|e| format!("could not read the kubeconfig: {e}"))?;
        if !file.contexts.iter().any(|c| c.name == context) {
            return Err(format!("No context named {context} in your kubeconfig"));
        }
        let opts = KubeConfigOptions {
            context: Some(context.to_owned()),
            ..Default::default()
        };
        let config = Config::from_kubeconfig(&opts)
            .await
            .map_err(|e| format!("could not read the kubeconfig for {context}: {e}"))?;
        let client = Client::try_from(config).map_err(describe)?;
        map.insert(context.to_owned(), client.clone());
        Ok(client)
    }
}

/// kube's error without the debug dump it adds to API errors, e.g. `pods "x" not found`.
fn describe(e: kube::Error) -> String {
    match e {
        kube::Error::Api(s) => s.message,
        e => e.to_string(),
    }
}

fn pods_api(client: Client, namespace: Option<&str>) -> Api<K8sPod> {
    match namespace {
        Some(ns) => Api::namespaced(client, ns),
        None => Api::all(client),
    }
}

/// Every object of one kind, in `namespace` or all of them.
async fn list<K>(client: Client, namespace: Option<&str>) -> Result<Vec<K>, String>
where
    K: kube::Resource<Scope = k8s_openapi::NamespaceResourceScope>
        + Clone
        + serde::de::DeserializeOwned
        + std::fmt::Debug,
    K::DynamicType: Default,
{
    let api: Api<K> = match namespace {
        Some(ns) => Api::namespaced(client, ns),
        None => Api::all(client),
    };
    api.list(&ListParams::default())
        .await
        .map(|l| l.items)
        .map_err(describe)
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
        api.list(&lp).await.map(|l| l.items).map_err(describe)
    }

    async fn pod(&self, context: &str, namespace: &str, name: &str) -> Result<K8sPod, String> {
        pods_api(self.client(context).await?, Some(namespace))
            .get(name)
            .await
            .map_err(describe)
    }

    async fn events(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
    ) -> Result<Vec<K8sEvent>, String> {
        let api: Api<K8sEvent> = Api::namespaced(self.client(context).await?, namespace);
        let lp = ListParams::default().fields(&format!("involvedObject.name={name}"));
        api.list(&lp).await.map(|l| l.items).map_err(describe)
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
            .map_err(describe)
    }

    async fn resources(
        &self,
        kind: KubeKind,
        context: &str,
        namespace: Option<&str>,
    ) -> Result<KubeObjects, String> {
        let c = self.client(context).await?;
        Ok(match kind {
            KubeKind::Pods => KubeObjects::Pods(list::<K8sPod>(c, namespace).await?),
            KubeKind::Deployments => {
                KubeObjects::Deployments(list::<Deployment>(c, namespace).await?)
            }
            KubeKind::Services => KubeObjects::Services(list::<Service>(c, namespace).await?),
            KubeKind::Ingresses => KubeObjects::Ingresses(list::<Ingress>(c, namespace).await?),
            KubeKind::CronJobs => KubeObjects::CronJobs(list::<CronJob>(c, namespace).await?),
            KubeKind::Jobs => KubeObjects::Jobs(list::<Job>(c, namespace).await?),
        })
    }

    async fn timed_logs(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
        container: &str,
        since: Option<Timestamp>,
        tail: u32,
    ) -> Result<String, String> {
        let since_time = since.and_then(|t| {
            k8s_openapi::jiff::Timestamp::new(t.timestamp(), t.timestamp_subsec_nanos() as i32).ok()
        });
        let lp = LogParams {
            container: Some(container.to_owned()),
            tail_lines: Some(i64::from(tail.max(1))),
            since_time,
            timestamps: true,
            ..Default::default()
        };
        pods_api(self.client(context).await?, Some(namespace))
            .logs(name, &lp)
            .await
            .map_err(describe)
    }
}

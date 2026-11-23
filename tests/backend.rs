use rustmine::backend::registry::Registry;
use rustmine::backend::spec::{BackendProvider, BackendSpec};
use rustmine::backend::static_list::StaticProvider;
use rustmine::status::Counters;

fn spec(provider: &str, id: &str, address: &str) -> BackendSpec {
    BackendSpec {
        provider: provider.into(),
        id: id.into(),
        name: id.into(),
        address: address.into(),
    }
}

#[test]
fn registry_replaces_one_provider_and_keeps_others() {
    let mut reg = Registry::new();
    let counters = Counters::new();
    reg.reconcile(
        "static",
        vec![spec("static", "a", "172.18.0.2:7551")],
        &counters,
    );
    reg.reconcile(
        "docker",
        vec![spec("docker", "b", "172.18.0.3:7551")],
        &counters,
    );
    let out = reg.reconcile(
        "static",
        vec![spec("static", "c", "172.18.0.4:7551")],
        &counters,
    );
    assert_eq!(out.added.len(), 1);
    assert_eq!(out.removed.len(), 1);
    assert_eq!(reg.all().len(), 2);
}

#[test]
fn registry_dedupes_identical_addresses_deterministically() {
    let mut reg = Registry::new();
    let counters = Counters::new();
    reg.reconcile("a", vec![spec("a", "z", "172.18.0.9:7551")], &counters);
    let out = reg.reconcile("b", vec![spec("b", "x", "172.18.0.9:7551")], &counters);
    assert_eq!(out.added.len(), 0);
    assert_eq!(reg.all().len(), 1);
    assert_eq!(
        counters
            .backend_address_conflicts
            .with_label_values(&["b"])
            .get(),
        1
    );
}

#[tokio::test]
async fn static_provider_returns_configured_backends() {
    let mut provider = StaticProvider::new(vec![spec("static", "dev", "172.18.0.4:7551")]);
    let specs = provider.reconcile().await.unwrap();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "dev");
}

#[tokio::test]
async fn list_backends_reconciles_the_static_configuration() {
    let config = rustmine::config::Config::from_yaml(
        "static:\n  - name: dev\n    address: \"172.18.0.4:7551\"\n",
    )
    .unwrap();

    let backends = rustmine::app::list_backends(&config).await.unwrap();
    assert_eq!(backends.len(), 1);
    assert_eq!(backends[0].name, "dev");
    assert_eq!(backends[0].address, "172.18.0.4:7551");
}

use rustmine::backend::docker::{resolve_inspect, spec_from_inspect};
use rustmine::config::DockerConfig;
use std::collections::HashMap;

fn inspect(json: &str) -> bollard::models::ContainerInspectResponse {
    serde_json::from_str(json).unwrap()
}

#[test]
fn mapping_uses_preferred_network_ip_and_container_name() {
    let cfg = DockerConfig {
        enabled: true,
        network: Some("minecraft".into()),
        ..DockerConfig::default()
    };
    let info = inspect(
        r#"{
      "Id":"abc","Name":"/world-a","State":{"Status":"running"},
      "Config":{"Labels":{"rustmine.enable":"true"}},
      "NetworkSettings":{"Networks":{
        "bridge":{"IPAddress":"172.17.0.2"},
        "minecraft":{"IPAddress":"172.18.0.4"}}}
    }"#,
    );
    let spec = spec_from_inspect(&info, &cfg).unwrap();
    assert_eq!(spec.name, "world-a");
    assert_eq!(spec.address, "172.18.0.4:7551");
}

#[test]
fn mapping_accepts_manymine_alias_and_port_label() {
    let cfg = DockerConfig::default();
    let info = inspect(
        r#"{
      "Id":"abc","Name":"/old","State":{"Status":"running"},
      "Config":{"Labels":{"manymine.enable":"true","rustmine.port":"7552","rustmine.name":"Old World"}},
      "NetworkSettings":{"Networks":{"bridge":{"IPAddress":"172.17.0.2"}}}
    }"#,
    );
    let spec = spec_from_inspect(&info, &cfg).unwrap();
    assert_eq!(spec.name, "Old World");
    assert_eq!(spec.address, "172.17.0.2:7552");
}

#[test]
fn mapping_skips_host_network_and_unlabelled_containers() {
    let cfg = DockerConfig::default();
    let host = inspect(
        r#"{"Id":"a","Name":"/h","State":{"Status":"running"},
      "Config":{"Labels":{"rustmine.enable":"true"}},"NetworkSettings":{"Networks":{"host":{"IPAddress":""}}}}"#,
    );
    assert!(spec_from_inspect(&host, &cfg).is_none());

    let plain = inspect(
        r#"{"Id":"b","Name":"/p","State":{"Status":"running"},
      "Config":{"Labels":{}},"NetworkSettings":{"Networks":{"bridge":{"IPAddress":"172.17.0.2"}}}}"#,
    );
    assert!(spec_from_inspect(&plain, &cfg).is_none());
}

#[test]
fn an_inspect_failure_keeps_the_last_good_spec() {
    let cfg = DockerConfig::default();
    let info = inspect(
        r#"{"Id":"abc","Name":"/world-a","State":{"Status":"running"},
      "Config":{"Labels":{"rustmine.enable":"true"}},
      "NetworkSettings":{"Networks":{"bridge":{"IPAddress":"172.17.0.2"}}}}"#,
    );

    let mut cache = HashMap::new();
    let first = resolve_inspect(&mut cache, "abc", Some(&info), &cfg).unwrap();
    assert_eq!(first.address, "172.17.0.2:7551");

    let cached = resolve_inspect(&mut cache, "abc", None, &cfg)
        .expect("a failed inspect must fall back to the last good spec");
    assert_eq!(cached.address, "172.17.0.2:7551");
    assert_eq!(cached.name, "world-a");
}

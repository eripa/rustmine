use rustmine::config::{Config, LogFormat};
use std::time::Duration;

#[test]
fn config_defaults_are_applied() {
    let cfg = Config::from_yaml("{}").unwrap();
    assert_eq!(cfg.listen.to_string(), "0.0.0.0:7551");
    assert_eq!(cfg.status_listen.to_string(), "127.0.0.1:9101");
    assert_eq!(cfg.probe_interval, Duration::from_secs(1));
    assert_eq!(cfg.unreachable_after, Duration::from_secs(3));
    assert_eq!(cfg.client_ttl, Duration::from_secs(300));
    assert_eq!(cfg.log_format, LogFormat::Json);
    assert!(!cfg.docker.enabled);
    assert!(cfg.static_backends.is_empty());
}

#[test]
fn config_parses_yaml_static_backends_and_durations() {
    let cfg = Config::from_yaml(
        "probe_interval: 250ms\nstatic:\n  - name: dev\n    address: \"172.18.0.4:7551\"\n",
    )
    .unwrap();
    assert_eq!(cfg.probe_interval, Duration::from_millis(250));
    assert_eq!(cfg.static_backends[0].name, "dev");
    assert_eq!(cfg.static_backends[0].address, "172.18.0.4:7551");
}

#[test]
fn config_rejects_unknown_keys() {
    let err = Config::from_yaml("nope: true").unwrap_err();
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn config_rejects_kubernetes_enabled() {
    let err = Config::from_yaml("kubernetes:\n  enabled: true\n").unwrap_err();
    assert!(
        err.to_string()
            .contains("Kubernetes provider is not implemented"),
        "{err}"
    );
}

#[test]
fn config_rejects_static_entry_pointing_at_router() {
    let err = Config::from_yaml(
        "listen: 0.0.0.0:7551\nstatic:\n  - name: self\n    address: \"127.0.0.1:7551\"\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("points at the router"), "{err}");
}

#[test]
fn config_rejects_non_ipv4_listen() {
    let err = Config::from_yaml("listen: \"[::]:7551\"").unwrap_err();
    assert!(err.to_string().contains("IPv4"), "{err}");
}

#[test]
fn config_rejects_static_entry_on_a_loopback_alias() {
    let err = Config::from_yaml("static:\n  - name: self\n    address: \"127.0.0.2:7551\"\n")
        .unwrap_err();
    assert!(err.to_string().contains("points at the router"), "{err}");
}

#[test]
fn config_rejects_bracketed_ipv6_loopback_static_entry() {
    let err =
        Config::from_yaml("static:\n  - name: self\n    address: \"[::1]:7551\"\n").unwrap_err();
    assert!(err.to_string().contains("points at the router"), "{err}");
}

#[test]
fn config_rejects_an_ipv6_static_backend() {
    let err =
        Config::from_yaml("static:\n  - name: v6\n    address: \"[fd00::5]:7551\"\n").unwrap_err();
    assert!(err.to_string().contains("IPv6"), "{err}");
}

#[test]
fn config_rejects_zero_probe_interval() {
    let err = Config::from_yaml("probe_interval: 0s\n").unwrap_err();
    assert!(err.to_string().contains("probe_interval"), "{err}");
}

#[test]
fn config_rejects_a_tiny_probe_interval() {
    let err = Config::from_yaml("probe_interval: 1ms\n").unwrap_err();
    assert!(err.to_string().contains("probe_interval"), "{err}");
}

#[test]
fn config_rejects_a_stale_unreachable_after() {
    let err = Config::from_yaml("unreachable_after: 11m\n").unwrap_err();
    assert!(err.to_string().contains("unreachable_after"), "{err}");
}

#[test]
fn config_rejects_a_client_ttl_above_one_hour() {
    let err = Config::from_yaml("client_ttl: 2h\n").unwrap_err();
    assert!(err.to_string().contains("client_ttl"), "{err}");
}

#[test]
fn config_rejects_a_tiny_docker_interval() {
    let err = Config::from_yaml("docker:\n  interval: 10ms\n").unwrap_err();
    assert!(err.to_string().contains("docker.interval"), "{err}");
}

#[test]
fn config_rejects_docker_port_zero() {
    let err = Config::from_yaml("docker:\n  port: 0\n").unwrap_err();
    assert!(err.to_string().contains("docker.port"), "{err}");
}

#[test]
fn config_rejects_unreachable_after_shorter_than_probe_interval() {
    let err = Config::from_yaml("probe_interval: 5s\nunreachable_after: 1s\n").unwrap_err();
    assert!(err.to_string().contains("unreachable_after"), "{err}");
}

#[test]
fn config_rejects_static_entry_without_a_port() {
    let err =
        Config::from_yaml("static:\n  - name: dev\n    address: \"172.18.0.4\"\n").unwrap_err();
    assert!(err.to_string().contains("host:port"), "{err}");
}

#[test]
fn config_rejects_two_static_backends_sharing_a_name() {
    let err = Config::from_yaml(
        "static:\n  - name: world\n    address: \"192.0.2.10:7551\"\n  - name: world\n    address: \"192.0.2.11:7551\"\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("more than once"), "{err}");
}

#[test]
fn config_defaults_to_lan_only() {
    let cfg = Config::from_yaml("{}").unwrap();
    assert!(cfg.lan_only);
    assert!(!Config::from_yaml("lan_only: false\n").unwrap().lan_only);
}

#[test]
fn cgnat_is_opt_in() {
    assert!(!Config::from_yaml("{}").unwrap().allow_cgnat);
    let cfg = Config::from_yaml("allow_cgnat: true\n").unwrap();
    assert!(cfg.allow_cgnat);
    assert!(cfg.lan_only, "the opt-in must not turn the LAN filter off");
}

#[test]
fn warnings_are_empty_for_the_secure_defaults() {
    assert!(Config::from_yaml("{}").unwrap().warnings().is_empty());
}

#[test]
fn a_non_loopback_status_listener_warns() {
    let cfg = Config::from_yaml("status_listen: 0.0.0.0:9101\n").unwrap();
    let warnings = cfg.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("status_listen"), "{warnings:?}");
}

#[test]
fn disabling_lan_only_warns() {
    let warnings = Config::from_yaml("lan_only: false\n").unwrap().warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("lan_only"), "{warnings:?}");
}

#[test]
fn advertise_address_must_be_ipv4() {
    let err = Config::from_yaml("advertise_address: \"::1\"\n").unwrap_err();
    assert!(err.to_string().contains("IPv4"), "{err}");
}

#[test]
fn a_loopback_advertise_address_is_local() {
    let cfg = Config::from_yaml("advertise_address: 127.0.0.1\n").unwrap();
    cfg.check_local_advertise_address().unwrap();
}

#[test]
fn an_unassigned_advertise_address_is_rejected() {
    let cfg = Config::from_yaml("advertise_address: 198.51.100.7\n").unwrap();
    assert!(cfg.check_local_advertise_address().is_err());
}

#[test]
fn config_rejects_a_bare_docker_label() {
    let err = Config::from_yaml("docker:\n  labels:\n    - rustmine.enable\n").unwrap_err();
    assert!(err.to_string().contains("key=value"), "{err}");
}

#[test]
fn config_rejects_a_docker_label_with_an_empty_key() {
    let err = Config::from_yaml("docker:\n  labels:\n    - \"=true\"\n").unwrap_err();
    assert!(err.to_string().contains("key=value"), "{err}");
}

#[test]
fn config_accepts_an_empty_docker_label_value() {
    Config::from_yaml("docker:\n  labels:\n    - \"rustmine.enable=\"\n").unwrap();
}

use rustmine::backend::docker::{resolve_inspect, socket_diagnosis, socket_gid, spec_from_inspect};
use rustmine::config::DockerConfig;
use std::collections::HashMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

fn inspect(json: &str) -> bollard::models::ContainerInspectResponse {
    serde_json::from_str(json).unwrap()
}

/// Bind a socket at `name` in a directory owned by that test alone, so the
/// tests can run in parallel and clean up without racing each other.
fn bind_test_socket(name: &str) -> (UnixListener, PathBuf) {
    let dir = std::env::temp_dir().join(format!("rustmine-socket-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("docker.sock");
    let listener = UnixListener::bind(&path).unwrap();
    (listener, path)
}

#[test]
fn published_port_mode_reaches_the_container_through_the_host() {
    // A runtime that proxies container addresses (OrbStack, Docker Desktop) can
    // drop fragmented datagrams, and a NetherNet offer is ~1.8 KB. Its port
    // forwarding does not, so the address becomes the host's published port.
    let cfg = DockerConfig {
        enabled: true,
        published_ports: true,
        ..DockerConfig::default()
    };
    let info = inspect(
        r#"{
      "Id":"abc","Name":"/world-a","State":{"Status":"running"},
      "Config":{"Labels":{"rustmine.enable":"true"}},
      "NetworkSettings":{
        "Networks":{"minecraft":{"IPAddress":"192.168.97.2"}},
        "Ports":{"7551/udp":[{"HostIp":"0.0.0.0","HostPort":"27551"}]}}
    }"#,
    );
    let spec = spec_from_inspect(&info, &cfg).unwrap();
    assert_eq!(spec.address, "127.0.0.1:27551");
}

#[test]
fn published_port_mode_uses_a_specific_host_address() {
    // `-p 192.0.2.10:27551:7551/udp` binds that address and not loopback, so
    // addressing the container as 127.0.0.1 would never reach it.
    let cfg = DockerConfig {
        enabled: true,
        published_ports: true,
        ..DockerConfig::default()
    };
    let info = inspect(
        r#"{
      "Id":"abc","Name":"/world-a","State":{"Status":"running"},
      "Config":{"Labels":{"rustmine.enable":"true"}},
      "NetworkSettings":{
        "Networks":{"minecraft":{"IPAddress":"192.168.97.2"}},
        "Ports":{"7551/udp":[{"HostIp":"192.0.2.10","HostPort":"27551"}]}}
    }"#,
    );
    let spec = spec_from_inspect(&info, &cfg).unwrap();
    assert_eq!(spec.address, "192.0.2.10:27551");
}

#[test]
fn published_port_mode_falls_back_to_the_container_address() {
    let cfg = DockerConfig {
        enabled: true,
        published_ports: true,
        ..DockerConfig::default()
    };
    let info = inspect(
        r#"{
      "Id":"abc","Name":"/unpublished","State":{"Status":"running"},
      "Config":{"Labels":{"rustmine.enable":"true"}},
      "NetworkSettings":{"Networks":{"bridge":{"IPAddress":"172.17.0.2"}}}}
    "#,
    );
    let spec = spec_from_inspect(&info, &cfg).unwrap();
    assert_eq!(spec.address, "172.17.0.2:7551");
}

#[test]
fn a_reachable_socket_is_not_blamed() {
    let (_listener, path) = bind_test_socket("reachable.sock");
    let message = socket_diagnosis(&path);
    assert!(
        message.contains("accepts connections"),
        "expected a reachable verdict, got: {message}"
    );
    assert!(message.contains(path.to_str().unwrap()));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn socket_gid_reports_the_sockets_group() {
    let (_listener, path) = bind_test_socket("gid.sock");
    let expected = std::fs::metadata(&path).unwrap().gid();
    assert_eq!(socket_gid(&path).unwrap(), expected);
    assert!(socket_gid(Path::new("/nonexistent/docker.sock")).is_err());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn a_missing_socket_names_the_path_and_the_remedy() {
    let message = socket_diagnosis(Path::new("/nonexistent/docker.sock"));
    assert!(message.contains("/nonexistent/docker.sock"), "{message}");
    assert!(message.contains("not connectable"), "{message}");
    assert!(message.contains("No such file"), "{message}");
    assert!(message.contains("force-recreate"), "{message}");
}

#[test]
fn a_socket_the_process_cannot_open_names_the_socket_group() {
    let (_listener, path) = bind_test_socket("denied.sock");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    // A privileged test run bypasses the permission check; the message under
    // test only exists for unprivileged callers.
    let unprivileged = UnixStream::connect(&path).is_err();

    let message = socket_diagnosis(&path);
    if unprivileged {
        assert!(message.contains("Permission denied"), "{message}");
        assert!(message.contains("socket group"), "{message}");
        assert!(message.contains("DOCKER_GID"), "{message}");
    }
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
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
fn mapping_skips_a_container_with_an_invalid_port_label() {
    let cfg = DockerConfig::default();
    for label in ["junk", "0"] {
        let info = inspect(&format!(
            r#"{{"Id":"abc","Name":"/world-a","State":{{"Status":"running"}},
          "Config":{{"Labels":{{"rustmine.enable":"true","rustmine.port":"{label}"}}}},
          "NetworkSettings":{{"Networks":{{"bridge":{{"IPAddress":"172.17.0.2"}}}}}}}}"#
        ));
        assert!(
            spec_from_inspect(&info, &cfg).is_none(),
            "label {label} must skip the container"
        );
    }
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

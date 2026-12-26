//! Database servers for integration tests, in containers (decision record 0049).
//!
//! Each server starts on first use and is shared by the tests of the process. A
//! static is never dropped, so a Ryuk container removes the servers instead: it
//! does so when its connection to this process closes, however the process ends.
//!
//! Without Docker (or Podman through `DOCKER_HOST`) the tests fail. They skip
//! only when `QUERYMOON_SKIP_SERVER_TESTS=1`.

use std::net::IpAddr;
use std::path::Path;
use std::sync::{LazyLock, OnceLock, mpsc};
use std::time::Duration;
use testcontainers::bollard::models::{HostConfig, PortBinding};
use testcontainers::core::{IntoContainerPort, Mount, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ContainerRequest, GenericImage, ImageExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::sync::OnceCell;

const SKIP: &str = "QUERYMOON_SKIP_SERVER_TESTS";
/// The variable other Testcontainers implementations use.
const SOCKET_OVERRIDE: &str = "TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE";
const PASSWORD: &str = "querymoon";
const SESSION_LABEL: &str = "dev.querymoon.test-session";
const RYUK_PORT: u16 = 8080;
/// For a server to start, without pulling its image.
const STARTUP: Duration = Duration::from_mins(3);

/// Where a test server listens, and its administrator.
#[derive(Debug, Clone)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub user: &'static str,
    pub password: &'static str,
}

/// PostgreSQL. It requires passwords over TCP, so wrong ones are rejected.
///
/// `None` when server tests are skipped.
///
/// # Panics
/// When the server cannot be started.
#[must_use]
pub fn postgres() -> Option<Server> {
    static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();
    shared(&SERVER, "postgres", || {
        // The server that initializes the data directory says so on stdout.
        let ready = "database system is ready to accept connections";
        let image = GenericImage::new("postgres", "17")
            .with_exposed_port(5432.tcp())
            .with_wait_for(WaitFor::message_on_stderr(ready))
            .with_env_var("POSTGRES_PASSWORD", PASSWORD)
            .with_env_var("POSTGRES_INITDB_ARGS", "--auth-host=scram-sha-256")
            .with_mount(Mount::tmpfs_mount("/var/lib/postgresql/data"));
        (image, 5432)
    })
}

/// `MySQL`; see [`postgres`].
///
/// # Panics
/// When the server cannot be started.
#[must_use]
pub fn mysql() -> Option<Server> {
    static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();
    shared(&SERVER, "root", || {
        mysql_image("mysql", "8.0", "MYSQL_ROOT_PASSWORD", "MySQL Community")
    })
}

/// `MariaDB`; see [`postgres`].
///
/// # Panics
/// When the server cannot be started.
#[must_use]
pub fn mariadb() -> Option<Server> {
    static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();
    shared(&SERVER, "root", || {
        mysql_image(
            "mariadb",
            "10.11",
            "MARIADB_ROOT_PASSWORD",
            "mariadb.org binary",
        )
    })
}

fn mysql_image(
    name: &str,
    tag: &str,
    password_var: &str,
    product: &str,
) -> (ContainerRequest<GenericImage>, u16) {
    // The server that initializes the data directory reports port 0, and MySQL's
    // X plugin port 33060.
    let ready = format!("port: 3306  {product}");
    let image = GenericImage::new(name, tag)
        .with_exposed_port(3306.tcp())
        .with_wait_for(WaitFor::message_on_stderr(ready))
        .with_env_var(password_var, PASSWORD)
        .with_mount(Mount::tmpfs_mount("/var/lib/mysql"));
    (image, 3306)
}

/// The server in `cell`, started by the first caller. A failed start is kept
/// too, so the other tests fail at once instead of trying again.
fn shared(
    cell: &OnceLock<Result<Server, String>>,
    user: &'static str,
    image: impl FnOnce() -> (ContainerRequest<GenericImage>, u16),
) -> Option<Server> {
    if std::env::var_os(SKIP).is_some_and(|value| value == "1") {
        eprintln!("skipped: {SKIP}=1");
        return None;
    }
    let server = cell.get_or_init(|| {
        let (image, port) = image();
        start(image, port, user)
    });
    match server {
        Ok(server) => Some(server.clone()),
        Err(err) => panic!(
            "cannot start a test database: {err}\nServer tests need local Docker, or Podman with \
             DOCKER_HOST set to its socket. Set {SKIP}=1 to skip them."
        ),
    }
}

/// Starts a container on a runtime of our own: the Docker client is shared and
/// must outlive the runtime of the test that starts the first server.
fn start(
    image: ContainerRequest<GenericImage>,
    port: u16,
    user: &'static str,
) -> Result<Server, String> {
    static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().expect("a tokio runtime"));
    let (done, result) = mpsc::channel();
    RUNTIME.spawn(async move {
        // The receiver waits below.
        let _ = done.send(start_container(image, port, user).await);
    });
    result
        .recv()
        .unwrap_or_else(|_| Err("the start panicked".into()))
}

async fn start_container(
    image: ContainerRequest<GenericImage>,
    port: u16,
    user: &'static str,
) -> Result<Server, String> {
    static REAPER: OnceCell<Result<TcpStream, String>> = OnceCell::const_new();
    let session = session();
    // First: from here on nothing is left behind.
    REAPER
        .get_or_init(|| start_reaper(&session))
        .await
        .as_ref()
        .map_err(Clone::clone)?;
    let container = image
        .with_host_config_modifier(move |host| publish_on_loopback(host, port))
        .with_label(SESSION_LABEL, &session)
        .with_startup_timeout(STARTUP)
        .start()
        .await
        .map_err(|err| err.to_string())?;
    let address = container
        .get_endpoint(port.tcp())
        .await
        .map_err(|err| err.to_string())?;
    keep(container);
    Ok(Server {
        host: address.ip().to_string(),
        port: address.port(),
        user,
        password: PASSWORD,
    })
}

/// Publish only the requested TCP port. Docker chooses a free host port.
/// Publishing all exposed ports would also expose services like MySQL X.
fn publish_on_loopback(host: &mut HostConfig, port: u16) {
    let binding = PortBinding {
        host_ip: Some("127.0.0.1".into()),
        host_port: Some(String::new()),
    };
    host.publish_all_ports = Some(false);
    host.port_bindings = Some([(port.tcp().to_string(), Some(vec![binding]))].into());
}

/// Check the daemon before giving Ryuk its socket. The published endpoint
/// checked later can differ from `DOCKER_HOST` (`TESTCONTAINERS_HOST_OVERRIDE`).
fn require_local_daemon(host: Option<&str>) -> Result<(), String> {
    let Some(host) = host else {
        return Ok(()); // Testcontainers discovers a local socket.
    };
    if host.starts_with("unix://") {
        return Ok(());
    }
    if let Some(("tcp" | "http", address)) = host.split_once("://") {
        let address = address.trim_end_matches('/');
        if address
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|addr| addr.ip().is_loopback())
            || address
                .strip_prefix("localhost:")
                .is_some_and(|port| port.parse::<u16>().is_ok())
        {
            return Ok(());
        }
    }
    if host.is_empty() {
        return Err("DOCKER_HOST is set but empty; unset it to use the default socket".into());
    }
    Err("remote DOCKER_HOST is not supported; use a local socket or loopback address".into())
}

/// Ports are published on the loopback of the daemon's host only, so it must be
/// ours too.
fn require_loopback(host: IpAddr) -> Result<(), String> {
    if host.is_loopback() {
        return Ok(());
    }
    Err(format!(
        "the containers are at {host}, but their ports are published only on 127.0.0.1 of the \
         Docker host. A remote DOCKER_HOST and tests inside a container are not supported"
    ))
}

/// Leaves the container running; the reaper removes it.
fn keep(container: ContainerAsync<GenericImage>) {
    std::mem::forget(container);
}

/// Identifies this process: ids are reused, also by processes in containers.
fn session() -> String {
    static SESSION: LazyLock<String> = LazyLock::new(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        format!("{}-{nanos}", std::process::id())
    });
    SESSION.clone()
}

/// Starts Ryuk and returns the connection that keeps the session's containers
/// alive.
async fn start_reaper(session: &str) -> Result<TcpStream, String> {
    require_local_daemon(std::env::var("DOCKER_HOST").ok().as_deref())?;
    let socket = docker_socket(
        cfg!(target_os = "macos"),
        |name| std::env::var(name).ok().filter(|value| !value.is_empty()),
        Path::exists,
    );
    let hint =
        format!("It was given the Docker socket {socket}; {SOCKET_OVERRIDE} names another one");
    let container = GenericImage::new("testcontainers/ryuk", "0.14.0")
        .with_exposed_port(RYUK_PORT.tcp())
        .with_env_var("RYUK_PORT", RYUK_PORT.to_string())
        // The connection is never reopened, so there is nothing to wait for.
        .with_env_var("RYUK_RECONNECTION_TIMEOUT", "100ms")
        .with_mount(Mount::bind_mount(&socket, "/var/run/docker.sock"))
        // SELinux keeps containers from the socket otherwise.
        .with_security_opt("label=disable")
        .with_host_config_modifier(|host| {
            publish_on_loopback(host, RYUK_PORT);
            host.auto_remove = Some(true);
        })
        .start()
        .await
        .map_err(|err| format!("Ryuk does not start: {err}. {hint}"))?;
    let address = container
        .get_endpoint(RYUK_PORT.tcp())
        .await
        .map_err(|err| err.to_string())?;
    require_loopback(address.ip())?;
    let filter = format!("label={SESSION_LABEL}={session}\n");
    // The published port may accept connections before Ryuk does.
    let mut attempts = 0;
    let connection = loop {
        match register(address, &filter).await {
            Ok(connection) => break connection,
            Err(err) if attempts == 100 => {
                return Err(format!("Ryuk does not answer: {err}. {hint}"));
            }
            Err(_) => attempts += 1,
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // It stops, and is removed, after its work.
    keep(container);
    Ok(connection)
}

async fn register(address: std::net::SocketAddr, filter: &str) -> std::io::Result<TcpStream> {
    let exchange = async {
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(filter.as_bytes()).await?;
        let mut answer = [0; 4];
        stream.read_exact(&mut answer).await?;
        if &answer == b"ACK\n" {
            Ok(stream)
        } else {
            Err(std::io::Error::other("filter not acknowledged"))
        }
    };
    tokio::time::timeout(Duration::from_secs(5), exchange).await?
}

/// The daemon's socket as the daemon's host sees it, to mount into Ryuk.
fn docker_socket(
    macos: bool,
    var: impl Fn(&str) -> Option<String>,
    exists: impl Fn(&Path) -> bool,
) -> String {
    const DEFAULT: &str = "/var/run/docker.sock";
    if let Some(path) = var(SOCKET_OVERRIDE) {
        return path;
    }
    let client = match var("DOCKER_HOST") {
        Some(host) => host.strip_prefix("unix://").map(str::to_owned),
        // The order in which testcontainers looks for the socket.
        None => [
            ("", DEFAULT),
            ("XDG_RUNTIME_DIR", "/.docker/run/docker.sock"),
            ("HOME", "/.docker/run/docker.sock"),
            ("HOME", "/.docker/desktop/docker.sock"),
            ("XDG_RUNTIME_DIR", "/docker.sock"),
        ]
        .into_iter()
        .filter_map(|(dir, path)| match dir {
            "" => Some(path.to_owned()),
            dir => var(dir).map(|dir| dir + path),
        })
        .find(|path| exists(Path::new(path))),
    };
    // On macOS the daemon always runs in a VM, and elsewhere sockets in the home
    // directory (Docker Desktop, Colima) lead into one. There the socket has the
    // default path.
    let in_vm =
        |path: &str| macos || var("HOME").is_some_and(|home| Path::new(path).starts_with(home));
    client
        .filter(|path| !in_vm(path))
        .unwrap_or_else(|| DEFAULT.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_the_requested_port_on_loopback() {
        let mut host = HostConfig {
            publish_all_ports: Some(true),
            ..HostConfig::default()
        };
        publish_on_loopback(&mut host, 3306);
        assert_eq!(host.publish_all_ports, Some(false));
        let ports = host.port_bindings.unwrap();
        assert_eq!(ports.len(), 1);
        let bindings = ports["3306/tcp"].as_ref().unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].host_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(bindings[0].host_port.as_deref(), Some(""));
    }

    #[test]
    fn checks_the_daemon_before_starting_ryuk() {
        assert!(require_local_daemon(None).is_ok());
        for host in [
            "unix:///run/user/1/podman/podman.sock",
            "tcp://localhost:2375",
            "http://127.0.0.1:2375/",
            "tcp://[::1]:2375",
        ] {
            assert!(require_local_daemon(Some(host)).is_ok(), "{host}");
        }
        for host in [
            "tcp://vm:2375",
            "http://192.0.2.1:2375",
            "tcp://[2001:db8::1]:2375",
            "tcp://localhost:2375@vm:2375",
        ] {
            assert!(require_local_daemon(Some(host)).is_err(), "{host}");
        }
        let err = require_local_daemon(Some("")).unwrap_err();
        assert!(err.contains("unset it"), "{err}");
    }

    #[test]
    fn rejects_containers_on_another_host() {
        assert_eq!(require_loopback([127, 0, 0, 1].into()), Ok(()));
        assert_eq!(
            require_loopback(std::net::Ipv6Addr::LOCALHOST.into()),
            Ok(())
        );
        let err = require_loopback([172, 17, 0, 1].into()).unwrap_err();
        assert!(err.contains("172.17.0.1"), "{err}");
        assert!(err.contains("not supported"), "{err}");
    }

    fn socket(vars: &[(&str, &str)], existing: &[&str]) -> String {
        socket_on(false, vars, existing)
    }

    fn socket_on(macos: bool, vars: &[(&str, &str)], existing: &[&str]) -> String {
        docker_socket(
            macos,
            |name| {
                let (_, value) = vars.iter().find(|(var, _)| *var == name)?;
                Some((*value).to_owned())
            },
            |path| existing.iter().any(|existing| Path::new(existing) == path),
        )
    }

    #[test]
    fn finds_the_socket_to_mount() {
        let default = "/var/run/docker.sock";
        let podman = ("DOCKER_HOST", "unix:///run/user/1/podman/podman.sock");
        let runtime = ("XDG_RUNTIME_DIR", "/run/user/1");
        let rootless = "/run/user/1/docker.sock";
        assert_eq!(socket(&[], &[]), default);
        assert_eq!(
            socket(&[podman], &[default]),
            "/run/user/1/podman/podman.sock"
        );
        assert_eq!(socket(&[("DOCKER_HOST", "tcp://vm:2375")], &[]), default);
        let desktop = ("DOCKER_HOST", "unix:///home/me/.docker/desktop/docker.sock");
        assert_eq!(socket(&[desktop, ("HOME", "/home/me")], &[]), default);
        assert_eq!(socket(&[runtime], &[rootless]), rootless);
        assert_eq!(socket(&[runtime], &[default, rootless]), default);
        assert_eq!(
            socket(
                &[("TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE", "/x.sock"), podman],
                &[]
            ),
            "/x.sock"
        );
    }

    #[test]
    fn mounts_the_default_socket_on_macos() {
        let default = "/var/run/docker.sock";
        let podman = "/var/folders/xx/T/podman/podman-machine-default-api.sock";
        let host = format!("unix://{podman}");
        assert_eq!(
            socket_on(true, &[("DOCKER_HOST", &host)], &[podman]),
            default
        );
        let vars = [("TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE", "/x.sock")];
        assert_eq!(socket_on(true, &vars, &[]), "/x.sock");
    }

    #[test]
    fn looks_for_the_socket_in_the_order_of_testcontainers() {
        let default = "/var/run/docker.sock";
        let vars = [("XDG_RUNTIME_DIR", "/run/user/1"), ("HOME", "/home/me")];
        let runtime = "/run/user/1/.docker/run/docker.sock";
        let home = "/home/me/.docker/run/docker.sock";
        let desktop = "/home/me/.docker/desktop/docker.sock";
        let rootless = "/run/user/1/docker.sock";
        assert_eq!(socket(&vars, &[default, runtime]), default);
        assert_eq!(socket(&vars, &[runtime, home, desktop, rootless]), runtime);
        // The client talks to a daemon in a VM, not to the rootless one.
        assert_eq!(socket(&vars, &[home, rootless]), default);
        assert_eq!(socket(&vars, &[desktop, rootless]), default);
        assert_eq!(socket(&vars, &[rootless]), rootless);
    }
}

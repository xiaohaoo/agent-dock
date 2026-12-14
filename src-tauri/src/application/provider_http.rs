use crate::{
    domain::{CommandError, ProviderCategory, provider_network},
    platform::network,
};
use reqwest::{Client, Url};
use std::time::Duration;

pub(super) fn target_url(mut url: Url, incoming_path: &str) -> Url {
    let base_path = url.path().trim_end_matches('/');
    let (incoming_path, incoming_query) = incoming_path
        .split_once('?')
        .map_or((incoming_path, None), |(path, query)| (path, Some(query)));
    let suffix = if !base_path.is_empty() && incoming_path.starts_with(base_path) {
        &incoming_path[base_path.len()..]
    } else {
        incoming_path
    };
    let suffix = if suffix.is_empty() { "/" } else { suffix };
    url.set_path(&format!("{base_path}{suffix}"));
    url.set_query(incoming_query);
    url.set_fragment(None);
    url
}

pub(crate) async fn client_for(
    url: &Url,
    category: &ProviderCategory,
    allow_local_provider: bool,
    timeout: Duration,
) -> Result<Client, CommandError> {
    provider_network::parse_url(url.as_str())?;
    let host = url
        .host_str()
        .ok_or_else(|| CommandError::invalid("Provider 主机无效"))?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = url
        .port_or_known_default()
        .ok_or_else(|| CommandError::invalid("Provider 端口无效"))?;
    let address_list = network::resolve_host(host, port).await?;
    client_for_addresses(url, category, allow_local_provider, timeout, &address_list)
}

fn client_for_addresses(
    url: &Url,
    category: &ProviderCategory,
    allow_local_provider: bool,
    timeout: Duration,
    address_list: &[std::net::SocketAddr],
) -> Result<Client, CommandError> {
    let host = url
        .host_str()
        .ok_or_else(|| CommandError::invalid("Provider 主机无效"))?
        .trim_start_matches('[')
        .trim_end_matches(']');
    provider_network::validate_addresses(
        address_list,
        allow_local_provider && matches!(category, ProviderCategory::Local),
    )?;
    Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10).min(timeout))
        .timeout(timeout)
        .resolve_to_addrs(host, address_list)
        .build()
        .map_err(|_| CommandError::internal("Provider HTTP 客户端初始化失败"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
        time::Instant,
    };

    #[test]
    fn provider_network_pinned_host_ignores_proxy_environment_and_does_not_follow_redirects() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_address = target.local_addr().unwrap();
        let trap = TcpListener::bind("127.0.0.1:0").unwrap();
        let trap_address = trap.local_addr().unwrap();
        target.set_nonblocking(true).unwrap();
        trap.set_nonblocking(true).unwrap();
        let received = Arc::new(AtomicU64::new(0));
        let count = received.clone();
        let server = std::thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(10) {
                if let Ok((mut connection, _)) = target.accept() {
                    // 非阻塞监听器在 Windows 上产生的连接仍继承非阻塞模式，先切回阻塞再设置读超时。
                    connection.set_nonblocking(false).unwrap();
                    connection
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut byte_array = [0_u8; 8192];
                    let size = connection.read(&mut byte_array).unwrap();
                    let request = String::from_utf8_lossy(&byte_array[..size]).to_ascii_lowercase();
                    assert!(request.contains(&format!(
                        "host: pin.example.invalid:{}",
                        target_address.port()
                    )));
                    assert!(request.contains("authorization: bearer isolated-pinning-key"));
                    count.fetch_add(1, Ordering::SeqCst);
                    write!(connection,"HTTP/1.1 302 Found\r\nLocation: http://{trap_address}/credential-trap\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        // 代理变量仅设置在隔离子进程，不污染并行测试或用户环境。
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "application::provider_http::tests::provider_network_proxy_child",
                "--ignored",
                "--nocapture",
            ])
            .env("AGENT_DOCK_NETWORK_FIXTURE", target_address.to_string());
        for key in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            child.env(key, format!("http://{trap_address}"));
        }
        for key in ["NO_PROXY", "no_proxy"] {
            child.env(key, "");
        }
        let output = child.output().unwrap();
        server.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(received.load(Ordering::SeqCst), 1);
        assert!(matches!(trap.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
    }

    #[test]
    #[ignore = "由父测试在带代理环境的隔离子进程显式运行"]
    fn provider_network_proxy_child() {
        let address: std::net::SocketAddr = std::env::var("AGENT_DOCK_NETWORK_FIXTURE")
            .unwrap()
            .parse()
            .unwrap();
        let url = Url::parse(&format!(
            "http://pin.example.invalid:{}/health",
            address.port()
        ))
        .unwrap();
        tauri::async_runtime::block_on(async {
            let client = client_for_addresses(
                &url,
                &ProviderCategory::Local,
                true,
                Duration::from_secs(2),
                &[address],
            )
            .unwrap();
            let reply = client
                .get(url)
                .bearer_auth("isolated-pinning-key")
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), reqwest::StatusCode::FOUND);
        });
    }
}

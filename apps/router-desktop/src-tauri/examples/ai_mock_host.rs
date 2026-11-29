//! Local-only native GUI acceptance helper; reuses the desktop's actual mock.
use router_desktop_lib::mock_server::MockServerManager;

fn main() {
    tauri::async_runtime::block_on(async {
        let mock = MockServerManager::default();
        let addr = mock.ensure_started().await.expect("start loopback mock");
        println!("MOCK_URL=http://{addr}/v1");
        println!("Local fixture only; no provider requests or prompt logging.");
        tokio::signal::ctrl_c().await.expect("wait for shutdown");
        mock.stop().await;
    });
}

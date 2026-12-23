//! Opt-in diagnostic. Runs only the VPN manager, never the download engine or HTTP server.
//! Uses the selected profile, the normal public IP services and NordVPN. A successful
//! fallback saves the same MTU preference as the app. No addresses or secrets are logged.
use lichtsaal_server::vpn::{Phase, VpnManager};
use std::time::Duration;

#[tokio::test]
#[ignore = "requires an explicitly selected live NordVPN profile and public IP checks"]
async fn nordvpn_exit_and_gate() {
    let dir = std::env::var_os("LICHTSAAL_LIVE_VPN_DIR").expect("Select the Lichtsaal profile directory");
    let vpn = VpnManager::start(dir.into()).unwrap();
    assert_eq!(vpn.status().provider, Some("nordvpn"));
    let mut expected = None;
    for pass in 0..2 {
        if pass == 1 {
            vpn.reconnect();
            assert!(vpn.net().is_none());
        }
        let mut previous = None;
        let mut first_mtu = None;
        tokio::time::timeout(Duration::from_secs(150), async {
            loop {
                let state = vpn.status();
                let current = (state.phase, state.mtu);
                if previous != Some(current) {
                    println!("phase={:?} mtu={:?} gate={}", state.phase, state.mtu, state.gate_open);
                    previous = Some(current);
                }
                first_mtu = first_mtu.or(state.mtu);
                if state.gate_open {
                    assert_eq!(state.phase, Phase::Protected);
                    assert!(state.tunnel_ip.is_some() && state.direct_ip.is_some());
                    assert_ne!(state.tunnel_ip, state.direct_ip);
                    assert!(vpn.net().is_some());
                    assert!(state.verified_secs_ago.is_some());
                    if let Some(mtu) = expected {
                        assert_eq!(first_mtu, Some(mtu));
                    }
                    expected = state.mtu;
                    println!(
                        "Distinct IPv4 exits verified. First MTU {first_mtu:?}, reduced={}",
                        state.reduced_mtu
                    );
                    break;
                }
                assert!(state.tunnel_ip.is_none());
                assert_ne!(state.phase, Phase::Error, "All VPN candidates failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("VPN did not verify in time");
    }
}

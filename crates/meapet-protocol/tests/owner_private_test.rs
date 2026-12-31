use meapet_protocol::{
    make_pong, messages::TestRecipient, IpcClient, IpcServer, PanelCommand, PetToPanel,
};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    sync::Arc,
    time::Duration,
};

#[test]
fn private_probe_non_panel_cannot_spend_the_action_by_registering() {
    let endpoint = format!(
        "isolated-probe-{}-{}",
        std::process::id(),
        meapet_protocol::unix_nanos_now()
    );
    let actions = Arc::new(AtomicUsize::new(0));
    let count = actions.clone();
    let _server = IpcServer::bind(&endpoint, move |req| {
        if matches!(req.command, PanelCommand::TestOnebotPrivate { .. }) {
            count.fetch_add(1, Ordering::Relaxed);
        }
        make_pong(&req)
    })
    .unwrap();
    let client = IpcClient::connect(&endpoint).unwrap();
    let wait = Duration::from_secs(3);
    for register in [false, true] {
        if register {
            client
                .send_command_and_wait_reply(PanelCommand::RegisterPanel, wait)
                .unwrap();
        }
        let cmd = PanelCommand::TestOnebotPrivate {
            recipient: TestRecipient::parse("10001").unwrap(),
        };
        assert!(matches!(
            client.send_command_and_wait_reply(cmd, wait).unwrap(),
            PetToPanel::JsonResponse { ok: false, .. }
        ));
    }
    assert_eq!(actions.load(Ordering::Relaxed), 0);
}

use super::*;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{rustls, TlsAcceptor};

#[tokio::test]
async fn online_upgrade_is_pinned_and_keeps_previous_version() {
    let pair = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let cert = pair.cert.der().clone();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(pair.key_pair.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert.clone()], key.into())
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/growth.json", listener.local_addr().unwrap());
    let raw = include_str!("../../../examples/plugins/growth-2.json");
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let mut stream = acceptor
                .accept(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{raw}",
                raw.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });
    let client = || {
        reqwest::Client::builder()
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_der(&cert).unwrap())
    };
    let root = std::env::temp_dir().join(format!("mea-online-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut reg = Registry::open(&root).unwrap();
    reg.apply(
        include_bytes!("../../../examples/plugins/growth-1.json"),
        None,
        None,
    )
    .unwrap();
    let id = Some("affection");
    let err = reg
        .import_using(&url, id, Some(&"0".repeat(64)), client())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"));
    assert_eq!(Profiles::load(&root).growth.unwrap().chat, 3);
    reg.import_using(&url, id, Some(&digest(raw.as_bytes()).unwrap()), client())
        .await
        .unwrap();
    assert_eq!(Profiles::load(&root).growth.unwrap().chat, 4);
    reg.rollback("affection").unwrap();
    assert_eq!(Profiles::load(&root).growth.unwrap().chat, 3);
    server.await.unwrap();
    drop(reg);
    fs::remove_dir_all(root).unwrap();
}

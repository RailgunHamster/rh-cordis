#![cfg(feature = "http")]
use ed25519_dalek::SigningKey;
use rh_cordis_packages::*;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
};

#[test]
fn verified_release_can_be_read_over_http() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("feed");
    let key = SigningKey::from_bytes(&[3; 32]);
    let data = b"standalone http artifact";
    build(
        &dir,
        ReleaseTarget {
            plugin: "demo",
            platform: "unit",
            version: "1.0.0".parse().unwrap(),
        },
        data,
        &[],
        80,
        &key,
    )
    .unwrap();
    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = server.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        for name in ["release.json", "release.sig", "full.bin"] {
            let (mut conn, _) = server.accept().unwrap();
            let mut reader = BufReader::new(&conn);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(&format!("GET /{name} ")));
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
            }
            let b = fs::read(dir.join(name)).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .unwrap();
            conn.write_all(&b).unwrap();
        }
    });
    let out = prepare(
        &Http(format!("http://{addr}")),
        "demo",
        "unit",
        &key.verifying_key(),
        None,
        &d.path().join("store"),
        1024,
    )
    .unwrap();
    assert_eq!(out.transfer, Transfer::Full);
    assert_eq!(fs::read(out.path).unwrap(), data);
    worker.join().unwrap();
}

//! Aggiornamento completo contro un finto server di release locale.

use astrodesk::update::{asset_name, install_to, latest, Release};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

type Files = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// Server HTTP minimo: risponde con il file il cui nome è nel percorso.
fn serve(files: Files) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&s).read_line(&mut line);
            let path = line.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
            let body = files.lock().unwrap().iter().find(|f| f.0 == path).map(|f| f.1.clone());
            let mut s = s;
            let _ = match body {
                Some(b) => {
                    write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len())
                        .and_then(|_| s.write_all(&b))
                }
                None => write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            };
        }
    });
    addr
}

fn hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn scarica_verifica_e_sostituisce() {
    let files: Files = Arc::default();
    let base = serve(files.clone());
    // Il pacchetto per Linux e Mac va estratto: qui si prova il file singolo di Windows
    if !cfg!(windows) {
        return;
    }
    let new_exe = b"versione nuova".to_vec();
    let json = format!(
        r#"{{"tag_name":"v9.9.9","html_url":"{base}/","assets":[
        {{"name":"{a}","browser_download_url":"{base}/{a}"}},
        {{"name":"SHA256SUMS.txt","browser_download_url":"{base}/SHA256SUMS.txt"}}]}}"#,
        a = asset_name()
    );
    {
        let mut f = files.lock().unwrap();
        f.push(("latest.json".into(), json.into_bytes()));
        f.push((asset_name().into(), new_exe.clone()));
        f.push(("SHA256SUMS.txt".into(), format!("{}  {}\n", hex(&new_exe), asset_name()).into_bytes()));
    }
    std::env::set_var("ASTRODESK_UPDATE_URL", format!("{base}/latest.json"));
    let release: Release = latest().unwrap();
    assert_eq!(release.version, "9.9.9");

    let dir = std::env::temp_dir().join(format!("astrodesk-upd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("AstroDesk.exe");
    std::fs::write(&target, "versione vecchia").unwrap();
    let cmd = install_to(&release, &target).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), new_exe);
    assert_eq!(cmd.get_program(), target.as_os_str());

    // Checksum sbagliato: niente sostituzione
    files.lock().unwrap().retain(|f| f.0 != "SHA256SUMS.txt");
    files
        .lock()
        .unwrap()
        .push(("SHA256SUMS.txt".into(), format!("{}  {}\n", "0".repeat(64), asset_name()).into_bytes()));
    let err = install_to(&release, &target).unwrap_err();
    assert!(err.contains("checksum"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), new_exe);
    let _ = std::fs::remove_dir_all(dir);
}

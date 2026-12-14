//! `cargo xtask ssh-fixtures keys|up|down|status`: manages the test-only SSH servers in
//! `test-infrastructure/ssh/` (T2.4). Uses the system `ssh-keygen` and `docker compose`, which exist on all three OSes.

use std::path::Path;
use std::process::Command;

pub fn run(root: &Path, action: &str) -> Result<String, String> {
    let dir = root.join("test-infrastructure").join("ssh");
    let generated = dir.join(".generated");
    match action {
        "keys" => {
            std::fs::create_dir_all(&generated)
                .map_err(|e| format!("{}: {e}", generated.display()))?;
            let client = generated.join("client_ed25519");
            let ca = generated.join("user_ca");
            if !client.exists() {
                keygen(&client, "jettyterm-fixture-client")?;
            }
            if !ca.exists() {
                keygen(&ca, "jettyterm-fixture-user-ca")?;
            }
            // Sign the client key as a user certificate for the `tester` principal (valid 52 weeks).
            let status = Command::new("ssh-keygen")
                .args(["-q", "-s"])
                .arg(&ca)
                .args([
                    "-I",
                    "jettyterm-fixture-tester",
                    "-n",
                    "tester",
                    "-V",
                    "+52w",
                ])
                .arg(client.with_extension("pub"))
                .status()
                .map_err(|e| format!("ssh-keygen: {e}"))?;
            if !status.success() {
                return Err("ssh-keygen failed to sign the client certificate".into());
            }
            Ok(format!("keys ready in {}", generated.display()))
        }
        "up" => {
            if !generated.join("client_ed25519.pub").exists() {
                run(root, "keys")?;
            }
            compose(&dir, &["up", "-d", "--build", "--wait"])?;
            Ok("SSH fixtures are up on 127.0.0.1:2201-2207 (see test-infrastructure/ssh/README.md)".into())
        }
        "down" => {
            compose(&dir, &["down", "--remove-orphans"])?;
            Ok("SSH fixtures stopped".into())
        }
        "status" => {
            compose(&dir, &["ps"])?;
            Ok(String::new())
        }
        other => Err(format!(
            "unknown ssh-fixtures action `{other}` (keys | up | down | status)"
        )),
    }
}

fn keygen(path: &Path, comment: &str) -> Result<(), String> {
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"])
        .arg(path)
        .status()
        .map_err(|e| format!("ssh-keygen: {e} (install OpenSSH client)"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("ssh-keygen failed for {}", path.display()))
    }
}

fn compose(dir: &Path, args: &[&str]) -> Result<(), String> {
    let status = Command::new("docker")
        .arg("compose")
        .args(args)
        .current_dir(dir)
        .status()
        .map_err(|e| format!("docker: {e} (is Docker/colima running?)"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("docker compose {} failed", args.join(" ")))
    }
}

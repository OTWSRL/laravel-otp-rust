//! What `otp:reset` says when the database's answer to its commit is lost: nobody can say whether the reset was made, so
//! the log and whoever ran the command are told that. The database is reached through something that lets everything
//! by but that one answer, on the servers: SQLite has no connection to lose.

mod common;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::log::{keep_the_log, logged};
use common::*;
use laravel::testing::prelude::*;

/// Stands in front of the database server, and gives its own port. Once told so, it lets the next commit by and
/// nobody hears the answer.
fn in_front_of(server: String) -> (u16, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its address").port();
    let loses = Arc::new(AtomicBool::new(false));
    let asked = Arc::clone(&loses);
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let Ok(server) = TcpStream::connect(&server) else {
                continue;
            };
            let (from_client, to_client) = (client.try_clone().expect("a copy"), client);
            let (from_server, to_server) = (server.try_clone().expect("a copy"), server);
            let asked = Arc::clone(&asked);
            std::thread::spawn(move || carries(from_client, to_server, Some(&asked)));
            std::thread::spawn(move || carries(from_server, to_client, None));
        }
    });

    (port, loses)
}

fn carries(mut from: TcpStream, mut to: TcpStream, loses: Option<&AtomicBool>) {
    let mut held = vec![0; 1 << 16];
    while let Ok(read) = from.read(&mut held) {
        if read == 0 {
            break;
        }
        let is_lost = held[..read].windows(6).any(|words| words == b"COMMIT")
            && loses.is_some_and(|loses| loses.swap(false, Ordering::SeqCst));
        if is_lost {
            let _ = from.shutdown(Shutdown::Both);
        }
        if to.write_all(&held[..read]).is_err() {
            break;
        }
        if is_lost {
            std::thread::sleep(Duration::from_millis(500));
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
}

#[laravel::test]
async fn a_reset_whose_answer_is_lost_is_told_as_one_that_may_have_been_made() -> laravel::Result<()> {
    let (connection, _) = database();
    if connection == "sqlite" {
        left_out("it has no connection to lose");
        return Ok(());
    }
    keep_the_log();
    let world = World::default();
    let own = Own::new(&world, "otp_kept_or_not").await?;
    let (server, name) = own.url.rsplit_once('/').expect("a database");
    let (who, host) = server.split_once('@').expect("a user and a host");
    let (port, loses) = in_front_of(host.to_owned());
    let plain = if connection == "postgres" {
        "sslmode=disable"
    } else {
        "ssl-mode=DISABLED"
    };
    let app = Own::app(&world, &format!("{who}@127.0.0.1:{port}/{name}?{plain}"));
    app.command("migrate --force").await.assert_exit_code(0);
    let ada = app
        .scope(async || {
            let ada = account("Ada", "administrator").await?;
            let mut browser = Browser::new(&app);
            browser.sign_in(&ada).await;
            sets_up_an_app(&mut browser).await;

            Ok::<_, laravel::Error>(ada)
        })
        .await?;
    world.told(1).await;

    let reset = async |code: u8| {
        let ran = app.command(&format!("otp:reset {}", ada.email)).await;
        ran.assert_exit_code(code);

        // The console wraps its lines.
        let said = format!("{} {}", ran.output(), ran.error_output());
        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    loses.store(true, Ordering::SeqCst);
    let said = reset(1).await;
    for part in [
        "did not say whether",
        "Nobody was told",
        "run it again",
        "nothing to reset",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    let lines = logged("was reset from the console");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("not known"), "{lines:?}");
    // It was made, which the same command tells.
    let again = reset(0).await;
    assert!(again.contains("There was nothing to reset."), "{again}");

    own.drop(&app).await
}

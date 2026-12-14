//! A tiny binary for the Flatpak symbol scan (`cargo xtask flatpak-symbols`): built with default features it links
//! the network checker; built with `--no-default-features` (the Flatpak build) it must contain no checker symbol.

fn main() {
    println!("checker compiled in: {}", jettyterm_update::has_checker());
    #[cfg(feature = "checker")]
    {
        // Referenced only so the default build really links the client (the positive control of the scan).
        if std::env::args().nth(1).as_deref() == Some("--connect") {
            let ok = jettyterm_update::net::Client::system().is_ok();
            println!("client: {ok}");
        }
    }
    let plan = jettyterm_update::source::plan(&Default::default(), false);
    println!("sources: {}", plan.sources.len());
}

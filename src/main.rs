use azuniverse_runtime::{BootOptions, boot};
use montblanc::config::Config;

fn main() -> anyhow::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.as_slice() == ["--version"] {
        println!("montblanc {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    anyhow::ensure!(
        args.is_empty()
            || args.as_slice() == ["serve"]
            || args.as_slice() == ["healthcheck"]
            || (args.len() == 2 && args[0] == "probe"),
        "usage: montblanc [serve|healthcheck|probe <admin-http-url>|--version]"
    );
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .try_init()
        .map_err(|error| anyhow::anyhow!("initialize logging: {error}"))?;
    let config = Config::from_env()?;
    let healthcheck = args.as_slice() == ["healthcheck"];
    boot::disable_seismograph_recording();
    boot::block_on_with(&BootOptions::new("montblanc"), |_| async move {
        if args.first().is_some_and(|arg| arg == "probe") {
            #[cfg(unix)]
            return montblanc::probe::run(&config, &args[1]).await;
            #[cfg(not(unix))]
            anyhow::bail!("the startup probe requires Unix sockets");
        }
        if healthcheck {
            return montblanc::probe::healthcheck(&config).await;
        }
        #[cfg(unix)]
        return montblanc::server::run(config).await;
        #[cfg(not(unix))]
        anyhow::bail!("Montblanc requires Unix sockets; run the Linux container")
    })
    .map_err(|error| anyhow::anyhow!("{error}"))?
}

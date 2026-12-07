use clap::{Parser, Subcommand};
use dashledge_helper::{api, config, net, paths, sampler, tls, tokens};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Dashledge Host Helper: reports this machine's hardware and live readings to Dashledge.
/// It only reads. It never runs commands, changes settings or reads your files.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The config file. Defaults to the system location.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// The folder for tokens and certificates. Defaults to the system location.
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the service (the default). The service manager starts this.
    Run,
    /// Make a token for one Dashledge install and print what to enter in Dashledge.
    Pair {
        /// A name for this Dashledge install, such as "office mac".
        #[arg(long)]
        name: String,
    },
    /// List tokens by name, when each was made and last used.
    Tokens,
    /// Revoke a token. Dashledge loses access at once.
    Revoke { name: String },
}

fn main() {
    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(paths::default_config);
    let data_dir = cli.data_dir.unwrap_or_else(paths::default_data_dir);
    let result = match cli.command.unwrap_or(Command::Run) {
        Command::Run => run(&config_path, data_dir),
        Command::Pair { name } => pair(&config_path, &data_dir, &name),
        Command::Tokens => list(&data_dir),
        Command::Revoke { name } => match tokens::revoke(&data_dir, &name) {
            Ok(true) => {
                println!("Revoked \"{name}\".");
                Ok(())
            }
            Ok(false) => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("No token is named \"{name}\"."),
            )),
            Err(e) => Err(e),
        },
    };
    if let Err(e) = result {
        eprintln!("dashledge-helper: {e}");
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            eprintln!(
                "The helper's folder belongs to the service. Run this as an administrator (sudo on macOS and Linux)."
            );
        }
        std::process::exit(1);
    }
}

fn when(ms: u64) -> String {
    let ago = dashledge_helper::now_ms().saturating_sub(ms) / 1000;
    match ago {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", ago / 60),
        3600..86400 => format!("{} h ago", ago / 3600),
        _ => format!("{} days ago", ago / 86400),
    }
}

fn list(data_dir: &std::path::Path) -> std::io::Result<()> {
    let entries = tokens::read(data_dir)?;
    if entries.is_empty() {
        println!("No tokens yet. Pair Dashledge with: dashledge-helper pair --name \"<name>\"");
        return Ok(());
    }
    let used = tokens::last_used(data_dir);
    for e in entries {
        let last = used
            .get(&e.name)
            .map(|t| when(*t))
            .unwrap_or_else(|| "never".into());
        println!(
            "{:<24} made {:<14} last used {}",
            e.name,
            when(e.created),
            last
        );
    }
    Ok(())
}

fn pair(
    config_path: &std::path::Path,
    data_dir: &std::path::Path,
    name: &str,
) -> std::io::Result<()> {
    use base64::Engine;
    let loaded = config::load(config_path);
    let (ca_pem, _) = tls::ensure_ca(data_dir)?;
    let fingerprint = tls::fingerprint(&ca_pem)?;
    let token = tokens::add(data_dir, name)?;
    // The address Dashledge will most likely reach: a private IPv4 on a wired or Wi-Fi
    // interface, never a VM bridge or VPN tunnel. Any others are listed below it.
    let mut others = Vec::new();
    let host = if loaded.bind.is_loopback() {
        loaded.bind.to_string()
    } else {
        let interfaces: Vec<(String, std::net::IpAddr)> =
            sysinfo::Networks::new_with_refreshed_list()
                .map(|n| {
                    n.iter()
                        .flat_map(|(name, d)| {
                            d.ip_networks()
                                .iter()
                                .map(move |i| (name.to_string_lossy().into_owned(), i.addr))
                        })
                        .collect()
                })
                .unwrap_or_default();
        let mut found = net::pairing_addresses(&interfaces).into_iter();
        let first = found.next();
        others = found.map(|a| a.to_string()).collect();
        first
            .map(|a| a.to_string())
            .or_else(|| sysinfo::System::host_name().ok())
            .unwrap_or_else(|| "localhost".into())
    };
    let address = format!("https://{host}:{}", loaded.config.port);
    let code = serde_json::json!({"v": 1, "address": address, "token": token, "caPem": ca_pem});
    let code = format!(
        "dlh1.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(code.to_string())
    );
    println!("Paired \"{name}\". In Dashledge, add a connection with these values:\n");
    println!("  Address          {address}");
    if !others.is_empty() {
        println!(
            "  (or)             {}",
            others
                .iter()
                .map(|h| format!("https://{h}:{}", loaded.config.port))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!("  Token            {token}");
    println!("  CA fingerprint   SHA256 {fingerprint}");
    println!("  CA certificate   paste the block below\n");
    print!("{ca_pem}");
    println!("\nPairing code (one line, for Dashledge's Host Helper setup):\n{code}\n");
    println!("The token is shown only now. Revoke it with: dashledge-helper revoke \"{name}\"");
    Ok(())
}

fn run(config_path: &std::path::Path, data_dir: PathBuf) -> std::io::Result<()> {
    let loaded = config::load(config_path);
    if let Some(problem) = loaded.problem {
        eprintln!("dashledge-helper: {problem}");
    }
    paths::ensure_private_dir(&data_dir)?;
    let snapshot = sampler::start();
    let addresses = snapshot.read().unwrap().addresses.clone();
    let host = sysinfo::System::host_name().ok();
    let material = tls::ensure(
        &data_dir,
        tls::subject_names(host.as_deref(), &loaded.config.names, &addresses),
    )?;
    let tokens = Arc::new(tokens::Store::open(&data_dir));
    let state = Arc::new(api::AppState {
        snapshot,
        tokens: tokens.clone(),
        limiter: api::Limiter::new(20.0, 40.0),
        started: Instant::now(),
        config_problem: loaded.problem,
        allow: loaded.allow.clone(),
    });
    let listener = std::net::TcpListener::bind((loaded.bind, loaded.config.port))?;
    eprintln!(
        "dashledge-helper {} listening on {}:{}, CA SHA256 {}",
        env!("CARGO_PKG_VERSION"),
        loaded.bind,
        loaded.config.port,
        material.fingerprint
    );
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async move {
            let handle = axum_server::Handle::new();
            let stopper = handle.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                stopper.graceful_shutdown(Some(Duration::from_secs(5)));
            });
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    tokens.save_used();
                }
            });
            api::serve(
                listener,
                api::tls_config(&material.cert_pem, &material.key_pem)?,
                state,
                handle,
            )
            .await
        })
}

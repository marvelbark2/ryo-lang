//! # Global Observability Metrics — items #36–#45
//!
//! Pure-std atomic counters/gauges live in `ryo-metrics`.
//! This module re-exports everything from there and adds the
//! `colored`-dependent startup log helper.

pub use ryo_metrics::*;

pub struct RouteStartupStatus {
    pub label: String,
    pub jit: bool,
}

// ── Structured JSON startup log (item #36) ────────────────────

pub struct StartupInfo {
    pub addr: std::net::SocketAddr,
    pub admin_port: Option<u16>,
    pub workers: usize,
    pub cores: usize,
    pub jit_routes: usize,
    pub jit_fns: usize,
    pub total_routes: usize,
    pub blocking_routes: usize,
    pub tls: bool,
    pub db_services: Vec<(String, String)>,
    pub ws_routes: usize,
    pub prebuilt_routes: usize,
    pub route_statuses: Vec<RouteStartupStatus>,
}

pub fn emit_route_startup_modes(route_statuses: &[RouteStartupStatus]) {
    use colored::Colorize;

    if route_statuses.is_empty() {
        return;
    }

    println!();
    println!("  {}", "▸ route modes".dimmed());
    for route in route_statuses {
        let mode = if route.jit {
            "jit".green()
        } else {
            "interpreted".yellow()
        };
        println!(
            "  {}  {} ({})",
            "         ".dimmed(),
            route.label.white(),
            mode
        );
    }
}

pub fn emit_startup_log(info: &StartupInfo) {
    use colored::Colorize;

    let pid = std::process::id();
    let protocol = if info.tls { "https" } else { "http" };
    let url = format!("{}://{}", protocol, info.addr);

    println!();
    println!("  {} {}", "Ryo".bold().cyan(), "server ready".dimmed());
    println!("  {}", "─".repeat(44).dimmed());
    println!();
    println!("  {}  {}", "▸ url".bold(), url.green().bold());
    if let Some(port) = info.admin_port {
        println!("  {}  http://{}:{}", "▸ admin".bold(), info.addr.ip(), port);
    }
    println!();
    println!("  {}  {}", "▸ pid".dimmed(), pid.to_string().white());
    println!(
        "  {}  {} workers on {} cpu cores",
        "▸ runtime".dimmed(),
        info.workers.to_string().white(),
        info.cores.to_string().white()
    );
    if info.tls {
        println!("  {}  {}", "▸ tls".dimmed(), "enabled".green());
    }
    println!();

    // Routes summary
    let jit_label = if info.jit_routes > 0 || info.jit_fns > 0 {
        format!(
            "{} jit, {} interpreted",
            info.jit_routes.to_string().green(),
            (info.total_routes - info.jit_routes).to_string().yellow()
        )
    } else {
        "all interpreted".yellow().to_string()
    };
    println!(
        "  {}  {} routes ({})",
        "▸ routes".dimmed(),
        info.total_routes.to_string().white(),
        jit_label
    );
    if info.blocking_routes > 0 {
        println!(
            "  {}  {} blocking (spawn_blocking)",
            "         ".dimmed(),
            info.blocking_routes.to_string().yellow()
        );
    }
    if info.prebuilt_routes > 0 {
        println!(
            "  {}  {} prebuilt (cached at startup)",
            "         ".dimmed(),
            info.prebuilt_routes.to_string().cyan()
        );
    }
    if info.ws_routes > 0 {
        println!(
            "  {}  {} websocket",
            "         ".dimmed(),
            info.ws_routes.to_string().magenta()
        );
    }
    if info.jit_fns > 0 {
        println!(
            "  {}  {} functions compiled to native",
            "▸ jit".dimmed(),
            info.jit_fns.to_string().green()
        );
    }

    emit_route_startup_modes(&info.route_statuses);

    // Database
    if !info.db_services.is_empty() {
        println!();
        for (name, driver) in &info.db_services {
            println!(
                "  {}  {} ({})",
                "▸ db".dimmed(),
                name.white(),
                driver.cyan()
            );
        }
    }

    println!();
    println!("  {}", "─".repeat(44).dimmed());
    println!();
}

pub struct BannerInfo {
    pub addr: std::net::SocketAddr,
    pub tls: bool,
    pub jit: bool,
}

pub fn emit_startup_banner(info: &BannerInfo) {
    use colored::Colorize;

    let version = env!("CARGO_PKG_VERSION");
    let scheme = if info.tls { "https" } else { "http" };
    let mode = if info.jit { "serve" } else { "dev" };

    println!();
    println!(
        "  {} {}  {}",
        "RYO".bold().green(),
        format!("v{version}").dimmed(),
        mode.dimmed()
    );
    println!();
    println!(
        "  {}  {}  {}://{}",
        "➜".green().bold(),
        "Local:  ".bold(),
        scheme,
        format!("localhost:{}", info.addr.port()).green().bold()
    );

    if let Some(network_ip) = get_local_network_ip() {
        println!(
            "  {}  {}  {}://{}",
            "➜".green().bold(),
            "Network:".bold(),
            scheme,
            format!("{}:{}", network_ip, info.addr.port())
                .green()
                .bold()
        );
    }

    println!();
}

fn get_local_network_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let addr = socket.local_addr().ok()?;
    let ip = addr.ip();
    if ip.is_loopback() || ip.is_unspecified() {
        None
    } else {
        Some(ip)
    }
}

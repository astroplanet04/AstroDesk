//! Apertura della porta UDP sul router con UPnP-IGD: con la porta aperta l'altro PC entra anche
//! quando il NAT non si lascia bucare. Molti router lo hanno attivo, altri no: è solo un aiuto.

use crate::wan::local_ip;
use igd_next::{search_gateway, PortMappingProtocol, SearchOptions};
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::time::Duration;

/// Durata chiesta al router: se AstroDesk si chiude la porta si richiude da sola.
const LEASE: u32 = 3600;

/// Apre (o rinnova) la porta. Ritorna l'indirizzo pubblico mappato.
pub fn map(port: u16) -> Option<SocketAddrV4> {
    let IpAddr::V4(local) = local_ip(false)? else { return None };
    let mut options = SearchOptions::default();
    options.timeout = Some(Duration::from_secs(3));
    options.single_search_timeout = Some(Duration::from_secs(2));
    let gateway = search_gateway(options).ok()?;
    let IpAddr::V4(external) = gateway.get_external_ip().ok()? else { return None };
    let local = SocketAddr::V4(SocketAddrV4::new(local, port));
    // Stessa porta fuori e dentro se libera, altrimenti quella che sceglie il router
    let outside = match gateway.add_port(PortMappingProtocol::UDP, port, local, LEASE, "AstroDesk") {
        Ok(()) => port,
        Err(_) => gateway.add_any_port(PortMappingProtocol::UDP, local, LEASE, "AstroDesk").ok()?,
    };
    Some(SocketAddrV4::new(external, outside))
}

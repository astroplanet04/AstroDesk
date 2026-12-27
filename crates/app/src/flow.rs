//! Controllo del flusso video lato host, sul modello di Parsec e del controllo GCC di WebRTC.
//!
//! Ogni fotogramma inviato viene confermato da chi guarda appena decodificato. Il tempo fra invio
//! e conferma dice se la linea regge: se cresce oltre il minimo recente si sta formando una coda
//! (in un router, nel modem DSL, nella cella FWA) e il bitrate scende subito; se resta basso
//! risale piano. Così il video usa la banda che c'è davvero, senza riempire buffer che
//! aggiungerebbero latenza. Con poca banda scende anche la risoluzione: meno pixel con più bit
//! ciascuno si vedono meglio di tanti pixel sgranati.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Bitrate minimo: sotto, anche a bassa risoluzione l'immagine diventa inutilizzabile.
pub const MIN_KBPS: u32 = 300;
/// Si parte da qui (o dal tetto, se più basso) e si sale finché la linea regge.
const START_KBPS: u32 = 3000;
/// Ritardo in più, oltre al minimo, che indica una coda (più un quarto del minimo: le reti
/// mobili e FWA hanno più oscillazione naturale).
const QUEUE_LIMIT: Duration = Duration::from_millis(25);
/// Il minimo dei ritardi si ricalcola su questa finestra: segue i cambi di percorso.
const BASE_WINDOW: Duration = Duration::from_secs(10);
/// Per quanto vale una stima della capacità della linea senza nuove misure.
const CAPACITY_AGE: Duration = Duration::from_secs(30);
/// Fotogrammi in viaggio al massimo, qualunque sia la latenza.
const MAX_FRAMES: usize = 12;
/// Bit per pixel sotto cui conviene scendere di risoluzione, e sopra cui si può risalire.
const BPP_DOWN: f64 = 0.045;
const BPP_UP: f64 = 0.07;
/// Altezze provate per il video, dalla più alta.
const HEIGHTS: [usize; 7] = [2160, 1440, 1080, 900, 720, 540, 360];

pub struct Flow {
    /// Fotogrammi in attesa di conferma: quando sono partiti e quanto pesano.
    sent: VecDeque<(Instant, usize)>,
    /// Ritardo minimo recente (rete scarica), in due metà per farlo scorrere.
    base: Option<Duration>,
    base_next: Option<Duration>,
    base_since: Instant,
    kbps: f64,
    cap: u32,
    /// Fase iniziale: sale in fretta finché non vede la prima coda.
    probing: bool,
    /// Byte confermati nella finestra in corso e banda consegnata misurata (kbit/s).
    acked: usize,
    acked_since: Instant,
    rate: Option<f64>,
    over: u32,
    /// Peso medio di un fotogramma, e fin quando ignorare le misure dopo uno molto più grande.
    avg_bytes: f64,
    grace: Option<Instant>,
    /// Capacità stimata della linea (kbit/s) e quando: la misura un fotogramma grande, i cui
    /// byte passano tutti di fila, o il video quando usa tutta la banda senza fare coda.
    capacity: Option<(f64, Instant)>,
    /// Banda consegnata all'ultima coda: vicino a questo valore si sale molto piano.
    ceiling: Option<(f64, Instant)>,
    last_down: Instant,
    last_up: Instant,
    /// Risoluzione scelta e quella che si vorrebbe, da quando.
    height: Option<usize>,
    want: Option<(usize, Instant)>,
    /// Fotogrammi dati per persi da `expire` la cui conferma può ancora arrivare: le prossime
    /// conferme sono loro, e non vanno attribuite ai fotogrammi più recenti.
    expired: usize,
    first: bool,
}

impl Flow {
    pub fn new(cap_kbps: u32, now: Instant) -> Self {
        let cap = cap_kbps.max(MIN_KBPS);
        Self {
            sent: VecDeque::new(),
            base: None,
            base_next: None,
            base_since: now,
            kbps: START_KBPS.min(cap) as f64,
            cap,
            probing: true,
            acked: 0,
            acked_since: now,
            rate: None,
            over: 0,
            avg_bytes: 0.0,
            grace: None,
            capacity: None,
            ceiling: None,
            last_down: now,
            last_up: now,
            height: None,
            want: None,
            expired: 0,
            first: true,
        }
    }

    /// Bitrate da dare all'encoder.
    pub fn kbps(&self) -> u32 {
        self.kbps as u32
    }

    /// Nuovo tetto (cambio di qualità): il bitrate attuale ci rientra subito.
    pub fn set_cap(&mut self, cap_kbps: u32) {
        self.cap = cap_kbps.max(MIN_KBPS);
        self.kbps = self.kbps.min(self.cap as f64);
    }

    pub fn in_flight(&self) -> usize {
        self.sent.len()
    }

    /// Ritardo minimo visto: andata e ritorno più decodifica, a rete scarica.
    pub fn base(&self) -> Option<Duration> {
        self.base
    }

    pub fn on_sent(&mut self, bytes: usize, now: Instant) {
        self.sent.push_back((now, bytes));
    }

    /// Conferma del fotogramma più vecchio (arrivano in ordine).
    pub fn on_ack(&mut self, now: Instant) {
        if self.expired > 0 {
            self.expired -= 1;
            return;
        }
        let Some((at, bytes)) = self.sent.pop_front() else { return };
        let delay = now.saturating_duration_since(at);

        // Il primo fotogramma è un keyframe e parte da solo: il suo ritardo comprende tutto il
        // tempo per far passare i suoi byte, quindi dà una stima per difetto della linea. Si
        // parte da lì invece che da un valore fisso: subito alti su una fibra, bassi su una DSL.
        if std::mem::take(&mut self.first) {
            self.avg_bytes = bytes as f64;
            if bytes >= 20_000 {
                let sample = bytes as f64 * 8.0 / delay.max(Duration::from_millis(5)).as_secs_f64() / 1000.0;
                self.capacity = Some((sample, now));
                self.kbps = (sample * 0.8).clamp(MIN_KBPS as f64, self.cap as f64);
            }
            // Quelli partiti dietro di lui hanno fatto la sua coda: non dicono nulla
            self.grace = Some(now + delay.min(Duration::from_secs(1)) + Duration::from_millis(50));
            return;
        }
        // Le misure fatte dietro un fotogramma grande non dicono nulla neanche sul minimo
        let in_grace = self.grace.is_some_and(|g| now < g);
        if in_grace {
            self.acked += bytes;
            return;
        }

        if now.duration_since(self.base_since) >= BASE_WINDOW / 2 {
            self.base = self.base_next.or(self.base).map(|b| b.min(delay));
            self.base_next = None;
            self.base_since = now;
        }
        self.base = Some(self.base.map_or(delay, |b| b.min(delay)));
        self.base_next = Some(self.base_next.map_or(delay, |b| b.min(delay)));
        let base = self.base.unwrap_or(delay);

        self.acked += bytes;
        let window = now.duration_since(self.acked_since);
        if window >= Duration::from_millis(500) {
            let measured = self.acked as f64 * 8.0 / window.as_secs_f64() / 1000.0;
            self.rate = Some(self.rate.map_or(measured, |r| r * 0.5 + measured * 0.5));
            self.acked = 0;
            self.acked_since = now;
        }
        // Un fotogramma molto più grande della media (keyframe, cambio di scena) arriva tardi per
        // forza, e con lui quelli che gli stanno dietro: non dicono nulla sulla coda. Si ignorano
        // finché, al bitrate attuale, quei byte hanno avuto il tempo di passare.
        let big = self.avg_bytes > 0.0 && bytes as f64 > self.avg_bytes * 2.5;
        self.avg_bytes =
            if self.avg_bytes == 0.0 { bytes as f64 } else { self.avg_bytes * 0.9 + bytes as f64 * 0.1 };
        if big {
            let transfer = Duration::from_secs_f64(bytes as f64 * 8.0 / (self.kbps * 1000.0));
            self.grace = Some(now + transfer + Duration::from_millis(50));
            // Quanto ci ha messo oltre il minimo è il tempo per far passare i suoi byte
            let spread = delay.saturating_sub(base).max(Duration::from_millis(5));
            let sample = bytes as f64 * 8.0 / spread.as_secs_f64() / 1000.0;
            let known = self.capacity.filter(|(_, t)| now.duration_since(*t) < CAPACITY_AGE);
            self.capacity = Some((known.map_or(sample, |(c, _)| c.max(sample)), now));
            // All'inizio la prima misura evita di partire troppo alti su una linea lenta,
            // o di metterci secondi a salire su una veloce
            if self.probing && known.is_none() {
                self.kbps = (sample * 0.8).clamp(MIN_KBPS as f64, self.cap as f64);
            }
        }
        if big {
            return;
        }

        let queue = delay.saturating_sub(base);
        let limit = QUEUE_LIMIT + base / 4;
        if queue > limit {
            self.over += 1;
        } else {
            self.over = 0;
        }
        // Due conferme di fila in ritardo (non un picco isolato), e non subito dopo un altro calo:
        // la riduzione precedente deve aver avuto il tempo di svuotare la coda
        // Il video usa davvero la banda che ha? A schermo quasi fermo manda poco, e allora né la
        // banda consegnata né un ritardo dicono molto sulla linea: si scende piano e di rado
        let busy = self.rate.is_some_and(|r| r >= self.kbps * 0.5);
        if let Some(rate) = self.rate.filter(|_| busy && queue <= limit / 2) {
            // Tutta questa banda è passata senza coda: la linea ne regge almeno tanta
            let known = self.capacity.filter(|(_, t)| now.duration_since(*t) < CAPACITY_AGE);
            self.capacity = Some((known.map_or(rate, |(c, _)| c.max(rate)), now));
        }
        let settle =
            if busy { (base + limit).max(Duration::from_millis(150)) } else { Duration::from_secs(1) };
        if self.over >= 2 && now.duration_since(self.last_down) >= settle {
            let next = match self.rate.filter(|r| busy && *r > MIN_KBPS as f64) {
                // La banda consegnata è il limite vero della linea: non serve scendere più sotto
                Some(rate) => (self.kbps * 0.85).min((rate * 0.95).max(self.kbps * 0.5)),
                // Poco traffico nostro: il ritardo viene da altro (CPU, altre app), si scende piano
                None => self.kbps * 0.92,
            };
            self.kbps = next.max(MIN_KBPS as f64);
            self.ceiling = Some((self.rate.unwrap_or(self.kbps).max(self.kbps), now));
            self.probing = false;
            self.last_down = now;
            self.over = 0;
            return;
        }
        // Si sale con la linea scarica. Anche se il video ora manda meno del bitrate: alzarlo non
        // costa nulla finché la scena è semplice, e intanto la risoluzione può risalire.
        // Il limite trovato vale per un po': poi la linea potrebbe essere migliorata
        if self.ceiling.is_some_and(|(_, t)| now.duration_since(t) > Duration::from_secs(12)) {
            self.ceiling = None;
        }
        let near = self.ceiling.is_some_and(|(c, _)| self.kbps >= c * 0.9);
        // Lontano dall'ultima coda e senza code da qualche secondo si torna a salire in fretta:
        // dopo un calo dovuto a un disturbo passeggero (altra app, Wi-Fi) non servono minuti
        let calm = now.duration_since(self.last_down) >= Duration::from_secs(4);
        let (step, every) = match (self.probing, near, calm) {
            (true, _, _) => (1.15, 250),
            (false, true, _) => (1.02, 1000),
            (false, false, true) => (1.10, 500),
            (false, false, false) => (1.06, 1000),
        };
        // Se il video manda meno del bitrate, salire non costa nulla finché la scena resta
        // semplice, ma al primo cambio di scena si manderebbe tutto: si resta entro la capacità
        // stimata (o una volta e mezza quello che passa, se non la si conosce ancora)
        let room = match (busy, self.capacity) {
            (true, _) => f64::MAX,
            (false, Some((c, _))) => c * 0.8,
            (false, None) => self.rate.unwrap_or(0.0).max(START_KBPS as f64 / 2.0) * 1.5,
        };
        if queue < limit / 2
            && self.kbps < room
            && now.duration_since(self.last_up) >= Duration::from_millis(every)
            && now.duration_since(self.last_down) >= Duration::from_millis(1500)
        {
            self.kbps = (self.kbps * step).min(room).min(self.cap as f64);
            self.last_up = now;
        }
    }

    /// Dimentica i fotogrammi mai confermati dopo 3 secondi: una conferma persa (o un viewer
    /// che non ne manda) non deve fermare il video per sempre.
    pub fn expire(&mut self, now: Instant) {
        while self.sent.front().is_some_and(|&(t, _)| now.duration_since(t) > Duration::from_secs(3)) {
            self.sent.pop_front();
            // Se la conferma arriva comunque andrà scartata; un viewer che non ne manda proprio
            // non deve però accumularne all'infinito
            self.expired = (self.expired + 1).min(MAX_FRAMES);
        }
    }

    /// Si può mandare un altro fotogramma? Ne restano in viaggio quanti ne servono a coprire la
    /// latenza, non di più: quelli in coda sarebbero solo immagini vecchie.
    pub fn can_send(&self, now: Instant, frame: Duration) -> bool {
        let Some(&(oldest, _)) = self.sent.front() else { return true };
        let base = self.base.unwrap_or(Duration::from_millis(100));
        let frames =
            ((base + Duration::from_millis(30)).as_secs_f64() / frame.as_secs_f64()).ceil() as usize + 1;
        let frames = frames.clamp(2, MAX_FRAMES);
        // Linea ferma (es. coda piena): si aspetta che si svuoti invece di aggiungere
        let stalled = now.duration_since(oldest) > base + Duration::from_millis(400);
        self.sent.len() < frames && !stalled
    }

    /// Altezza del gradino sotto `height` (lato corto), per chi deve alleggerire la codifica.
    pub fn step_below(height: usize) -> usize {
        HEIGHTS.iter().copied().find(|&h| h < height).unwrap_or(HEIGHTS[HEIGHTS.len() - 1])
    }

    /// Altezza del gradino sopra `height`.
    pub fn step_above(height: usize) -> usize {
        HEIGHTS.iter().rev().copied().find(|&h| h > height).unwrap_or(HEIGHTS[0])
    }

    /// Risoluzione del video per uno schermo `native` (larghezza, altezza): la più alta che a
    /// questo bitrate ha abbastanza bit per pixel, senza superare `max_height`.
    /// Scende dopo 2 secondi di banda scarsa, risale dopo 8 di banda abbondante.
    pub fn resolution(
        &mut self,
        native: (usize, usize),
        max_height: usize,
        fps: f64,
        now: Instant,
    ) -> (usize, usize) {
        let (nw, nh) = native;
        let short = nw.min(nh).max(1);
        let top = short.min(max_height.max(HEIGHTS[HEIGHTS.len() - 1]));
        let ladder: Vec<usize> =
            std::iter::once(top).chain(HEIGHTS.iter().copied().filter(|&h| h < top)).collect();
        // Prima della prima misura si assume il ritmo pieno
        let fps = if fps > 0.0 { fps.clamp(30.0, 60.0) } else { 60.0 };
        let bits = self.kbps * 1000.0 / fps;
        let pixels = |h: usize| (nw * nh) as f64 * (h as f64 / short as f64).powi(2);
        let current = self.height.filter(|h| ladder.contains(h)).unwrap_or_else(|| {
            // Prima scelta: subito quella giusta, senza attese
            *ladder.iter().find(|&&h| bits / pixels(h) >= BPP_DOWN).unwrap_or(&ladder[ladder.len() - 1])
        });
        let i = ladder.iter().position(|&h| h == current).unwrap_or(0);
        let wanted = if bits / pixels(current) < BPP_DOWN && i + 1 < ladder.len() {
            ladder[i + 1]
        } else if i > 0 && bits / pixels(ladder[i - 1]) >= BPP_UP {
            // Anche più gradini insieme: ogni cambio costa un keyframe
            *ladder[..i].iter().find(|&&h| bits / pixels(h) >= BPP_UP).unwrap_or(&ladder[i - 1])
        } else {
            current
        };
        let mut chosen = current;
        if wanted == current {
            self.want = None;
        } else {
            // Il timer vale finché si vuole andare nella stessa direzione, anche se il gradino
            // esatto oscilla col bitrate
            let since = match self.want {
                Some((h, t)) if (h > current) == (wanted > current) => {
                    self.want = Some((wanted, t));
                    t
                }
                _ => {
                    self.want = Some((wanted, now));
                    now
                }
            };
            // Si risale con calma, tranne all'inizio quando la linea non ha ancora mai fatto coda
            let wait = match (wanted < current, self.probing) {
                (true, _) => Duration::from_secs(2),
                (false, true) => Duration::from_secs(3),
                (false, false) => Duration::from_secs(8),
            };
            if now.duration_since(since) >= wait {
                chosen = wanted;
                self.want = None;
            }
        }
        self.height = Some(chosen);
        let scale = chosen as f64 / short as f64;
        (((nw as f64 * scale).round() as usize) & !1, ((nh as f64 * scale).round() as usize) & !1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    /// Linea simulata: una coda FIFO davanti a `kbps` di capacità, poi `rtt` di andata e ritorno.
    struct Link {
        now: Instant,
        free: Instant,
        arrivals: VecDeque<Instant>,
    }

    impl Link {
        fn new() -> Self {
            let now = Instant::now();
            Self { now, free: now, arrivals: VecDeque::new() }
        }

        /// Bitrate scelto dopo `secs` secondi e ritardo medio di consegna nell'ultimo secondo.
        fn run(&mut self, flow: &mut Flow, kbps: f64, rtt: Duration, secs: u64) -> (u32, Duration) {
            let start = self.now;
            let (mut late, mut count) = (Duration::ZERO, 0u32);
            while self.now.duration_since(start) < Duration::from_secs(secs) {
                let now = self.now;
                while self.arrivals.front().is_some_and(|&t| t <= now) {
                    self.arrivals.pop_front();
                    flow.on_ack(now);
                }
                flow.expire(now);
                if flow.can_send(now, FRAME) {
                    // Il video usa tutto il bitrate che gli si dà
                    let bytes = (flow.kbps() as f64 * 1000.0 / 8.0 / 60.0) as usize;
                    flow.on_sent(bytes, now);
                    self.free =
                        self.free.max(now) + Duration::from_secs_f64(bytes as f64 * 8.0 / (kbps * 1000.0));
                    let ack = self.free + rtt;
                    if now.duration_since(start) >= Duration::from_secs(secs - 1) {
                        late += ack - now;
                        count += 1;
                    }
                    self.arrivals.push_back(ack);
                }
                self.now += FRAME;
            }
            (flow.kbps(), late / count.max(1))
        }
    }

    #[test]
    fn si_adatta_a_una_dsl_lenta() {
        // DSL da 4 Mbit/s con 30 ms: il video deve stare sotto la capacità, senza coda
        let mut link = Link::new();
        let mut flow = Flow::new(20_000, link.now);
        let (kbps, delay) = link.run(&mut flow, 4000.0, Duration::from_millis(30), 30);
        assert!((2500..=4000).contains(&kbps), "{kbps} kbit/s");
        assert!(delay < Duration::from_millis(30 + 60), "ritardo medio {delay:?}");
    }

    #[test]
    fn sfrutta_una_linea_veloce() {
        // Fibra da 50 Mbit/s: il bitrate arriva al tetto scelto
        let mut link = Link::new();
        let mut flow = Flow::new(12_000, link.now);
        let (kbps, delay) = link.run(&mut flow, 50_000.0, Duration::from_millis(15), 20);
        assert_eq!(kbps, 12_000);
        assert!(delay < Duration::from_millis(40), "{delay:?}");
    }

    #[test]
    fn scende_quando_la_banda_cala() {
        // FWA: da 15 a 3 Mbit/s di colpo (cella congestionata)
        let mut link = Link::new();
        let mut flow = Flow::new(20_000, link.now);
        let (high, _) = link.run(&mut flow, 15_000.0, Duration::from_millis(40), 20);
        assert!(high > 9000, "{high}");
        let (low, delay) = link.run(&mut flow, 3000.0, Duration::from_millis(40), 10);
        assert!((1500..=3000).contains(&low), "{low}");
        assert!(delay < Duration::from_millis(40 + 80), "{delay:?}");
    }

    #[test]
    fn finestra_segue_la_latenza() {
        let now = Instant::now();
        let mut flow = Flow::new(8000, now);
        // Senza misure: almeno due fotogrammi
        flow.on_sent(1000, now);
        flow.on_sent(1000, now);
        assert!(flow.can_send(now, FRAME));
        // Con 100 ms di andata e ritorno a 60 fps servono 8-9 fotogrammi in viaggio
        flow.base = Some(Duration::from_millis(100));
        for _ in 0..6 {
            flow.on_sent(1000, now);
        }
        assert!(flow.can_send(now, FRAME));
        for _ in 0..3 {
            flow.on_sent(1000, now);
        }
        assert!(!flow.can_send(now, FRAME));
        // Linea ferma: niente altri fotogrammi anche con la finestra libera
        let mut flow = Flow::new(8000, now);
        flow.base = Some(Duration::from_millis(20));
        flow.on_sent(1000, now);
        assert!(!flow.can_send(now + Duration::from_millis(500), FRAME));
        // Conferme in più non rompono nulla
        flow.on_ack(now);
        flow.on_ack(now);
        assert_eq!(flow.in_flight(), 0);
    }

    #[test]
    fn schermo_quasi_fermo_non_fa_crollare_il_bitrate() {
        // Pochi byte al secondo e qualche ritardo dovuto ad altro (CPU occupata): niente crollo
        let start = Instant::now();
        let mut flow = Flow::new(8000, start);
        flow.kbps = 4000.0;
        let mut now = start;
        for i in 0..300 {
            flow.on_sent(300, now);
            let late = if i % 40 < 6 { 90 } else { 30 };
            flow.on_ack(now + Duration::from_millis(late));
            now += Duration::from_millis(20);
        }
        assert!(flow.kbps() >= 2000, "{}", flow.kbps());
    }

    #[test]
    fn il_primo_keyframe_misura_la_linea() {
        // DSL da 2 Mbit/s: un keyframe da 60 kB ci mette 240 ms oltre i 40 di base
        let start = Instant::now();
        let mut flow = Flow::new(10_000, start);
        let mut now = start;
        for _ in 0..20 {
            flow.on_sent(2000, now);
            flow.on_ack(now + Duration::from_millis(40));
            now += Duration::from_millis(16);
        }
        flow.on_sent(60_000, now);
        flow.on_ack(now + Duration::from_millis(280));
        assert!((1400..=1800).contains(&flow.kbps()), "{}", flow.kbps());
        // Schermo quasi fermo dopo: il bitrate non sale oltre la capacità misurata
        now += Duration::from_millis(300);
        for _ in 0..1500 {
            flow.on_sent(300, now);
            flow.on_ack(now + Duration::from_millis(40));
            now += Duration::from_millis(16);
        }
        assert!(flow.kbps() <= 1700, "{}", flow.kbps());
    }

    #[test]
    fn keyframe_grande_non_e_una_coda() {
        let start = Instant::now();
        let mut flow = Flow::new(8000, start);
        let mut now = start;
        for _ in 0..120 {
            flow.on_sent(10_000, now);
            now += Duration::from_millis(20);
            flow.on_ack(now);
        }
        let before = flow.kbps();
        // 150 kB a 8 Mbit/s: 150 ms per forza, e due di fila
        for _ in 0..2 {
            flow.on_sent(150_000, now);
            now += Duration::from_millis(170);
            flow.on_ack(now);
        }
        assert!(flow.kbps() >= before, "{} < {before}", flow.kbps());
    }

    #[test]
    fn risoluzione_scende_e_risale_con_calma() {
        let start = Instant::now();
        let mut flow = Flow::new(20_000, start);
        flow.kbps = 12_000.0;
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start), (1920, 1080));
        // Banda scarsa: per 2 secondi resta, poi scende di un gradino alla volta
        flow.kbps = 2000.0;
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start + Duration::from_secs(1)), (1920, 1080));
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start + Duration::from_secs(3)), (1600, 900));
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start + Duration::from_secs(4)), (1600, 900));
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start + Duration::from_secs(6)), (1280, 720));
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start + Duration::from_secs(7)), (1280, 720));
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start + Duration::from_secs(9)), (960, 540));
        // A 30 fps gli stessi bit bastano per pixel più grandi
        assert_eq!(flow.resolution((1920, 1080), 2160, 30.0, start + Duration::from_secs(10)), (960, 540));
        assert_eq!(flow.resolution((1920, 1080), 2160, 30.0, start + Duration::from_secs(19)), (1280, 720));
        // Tetto di qualità e schermi strani
        let mut flow = Flow::new(20_000, start);
        flow.kbps = 20_000.0;
        assert_eq!(flow.resolution((2560, 1440), 720, 60.0, start), (1280, 720));
        let mut flow = Flow::new(20_000, start);
        flow.kbps = 20_000.0;
        assert_eq!(flow.resolution((1366, 768), 2160, 60.0, start), (1366, 768));
        assert_eq!(flow.resolution((1080, 1920), 2160, 60.0, start), (1080, 1920));
        let mut flow = Flow::new(300, start);
        assert_eq!(flow.resolution((1920, 1080), 2160, 60.0, start), (640, 360));
        assert_eq!(flow.resolution((100, 50), 2160, 60.0, start), (100, 50));
    }

    #[test]
    fn conferme_tardive_non_si_disallineano() {
        let t0 = Instant::now();
        let mut flow = Flow::new(10_000, t0);
        // primo keyframe confermato normalmente
        flow.on_sent(50_000, t0);
        flow.on_ack(t0 + Duration::from_millis(60));
        // tre fotogrammi le cui conferme arrivano dopo la scadenza
        for k in 0..3 {
            flow.on_sent(5_000, t0 + Duration::from_millis(100 + k * 17));
        }
        let late = t0 + Duration::from_millis(3_500);
        flow.expire(late);
        assert_eq!(flow.in_flight(), 0);
        // nuovo fotogramma con 40 ms di andata e ritorno; le tre vecchie conferme arrivano prima
        flow.on_sent(5_000, late);
        for _ in 0..3 {
            flow.on_ack(late + Duration::from_millis(5));
        }
        assert_eq!(flow.in_flight(), 1, "le conferme vecchie non devono consumare quello nuovo");
        flow.on_ack(late + Duration::from_millis(40));
        assert_eq!(flow.in_flight(), 0);
        assert_eq!(flow.base(), Some(Duration::from_millis(40)));
    }

    #[test]
    fn risalita_non_riparte_se_il_gradino_oscilla() {
        let start = Instant::now();
        let mut flow = Flow::new(20_000, start);
        flow.probing = false;
        flow.kbps = 1000.0;
        assert_eq!(flow.resolution((1920, 1080), 1080, 60.0, start), (640, 360));
        // Il bitrate oscilla fra un valore che regge 720p e uno che regge solo 540p
        for k in 1..=9 {
            flow.kbps = if k % 2 == 0 { 4400.0 } else { 3500.0 };
            flow.resolution((1920, 1080), 1080, 60.0, start + Duration::from_secs(k));
        }
        assert_ne!(flow.height, Some(360), "dopo 8 secondi di banda abbondante deve essere risalita");
    }
}

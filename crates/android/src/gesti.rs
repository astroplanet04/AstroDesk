//! Dita sullo schermo -> azioni del mouse e zoom. Nessuna dipendenza dalla rete o dal disegno.

use eframe::egui::{Pos2, TouchPhase, Vec2};

/// Oltre questa distanza (punti) il dito si sta muovendo.
const SOGLIA: f32 = 10.0;
/// Sotto questo tempo un movimento può essere l'inizio di un gesto a due dita.
const ATTESA_SECONDO: f64 = 0.08;
pub const PRESSIONE_LUNGA: f64 = 0.5;
/// Due tocchi entro questi limiti cadono nello stesso punto: il PC li vede come doppio clic.
const DOPPIO_TEMPO: f64 = 0.4;
const DOPPIO_SPAZIO: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Azione {
    Click(Pos2),
    ClickDestro(Pos2),
    Giu(Pos2),
    Muovi(Pos2),
    Su(Pos2),
    /// due dita nella stessa direzione: spostamento in punti
    Scorri(Pos2, Vec2),
    /// pizzico: centro, fattore, spostamento
    Zoom(Pos2, f32, Vec2),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Modo {
    Incerto,
    Scorri,
    Zoom,
}

#[derive(Clone, Copy, Debug)]
enum Stato {
    Fermo,
    Tocco {
        inizio: Pos2,
        quando: f64,
    },
    Trascina,
    Due {
        modo: Modo,
        centro: Pos2,
        distanza: f32,
    },
    /// gesto finito: si aspetta che tutte le dita si alzino
    Ignora,
}

pub struct Gesti {
    dita: Vec<(u64, Pos2)>,
    stato: Stato,
    ultimo: Option<(Pos2, f64)>,
}

impl Default for Gesti {
    fn default() -> Self {
        Self { dita: Vec::new(), stato: Stato::Fermo, ultimo: None }
    }
}

impl Gesti {
    pub fn tocco(&mut self, id: u64, fase: TouchPhase, pos: Pos2, ora: f64, out: &mut Vec<Azione>) {
        match fase {
            TouchPhase::Start => {
                self.dita.retain(|d| d.0 != id);
                self.dita.push((id, pos));
                self.stato = match (self.dita.len(), self.stato) {
                    (1, _) => Stato::Tocco { inizio: pos, quando: ora },
                    (2, Stato::Tocco { .. } | Stato::Trascina) => {
                        if matches!(self.stato, Stato::Trascina) {
                            out.push(Azione::Su(self.dita[0].1));
                        }
                        let (centro, distanza) = self.coppia();
                        Stato::Due { modo: Modo::Incerto, centro, distanza }
                    }
                    (_, s) => {
                        debug_assert!(!matches!(s, Stato::Trascina));
                        Stato::Ignora
                    }
                };
            }
            TouchPhase::Move => {
                let Some(dito) = self.dita.iter_mut().find(|d| d.0 == id) else { return };
                if dito.1 == pos {
                    return;
                }
                dito.1 = pos;
                self.mosso(pos, ora, out);
            }
            TouchPhase::End => {
                let Some(i) = self.dita.iter().position(|d| d.0 == id) else { return };
                self.dita.remove(i);
                match self.stato {
                    Stato::Tocco { inizio, quando } => {
                        // Spostamento rapido e corto: un trascinamento più veloce della soglia di tempo
                        if inizio.distance(pos) > SOGLIA {
                            out.extend([Azione::Giu(inizio), Azione::Muovi(pos), Azione::Su(pos)]);
                        } else if ora - quando >= PRESSIONE_LUNGA {
                            out.push(Azione::ClickDestro(inizio));
                        } else {
                            let p = match self.ultimo {
                                Some((p, t))
                                    if ora - t < DOPPIO_TEMPO && p.distance(inizio) < DOPPIO_SPAZIO =>
                                {
                                    p
                                }
                                _ => inizio,
                            };
                            self.ultimo = Some((p, ora));
                            out.push(Azione::Click(p));
                        }
                    }
                    Stato::Trascina => out.push(Azione::Su(pos)),
                    _ => {}
                }
                self.stato = if self.dita.is_empty() { Stato::Fermo } else { Stato::Ignora };
            }
            // Android annulla tutte le dita insieme: nessun clic, ma il tasto va rilasciato
            TouchPhase::Cancel => self.annulla(out),
        }
    }

    pub fn annulla(&mut self, out: &mut Vec<Azione>) {
        if let (Stato::Trascina, Some(d)) = (self.stato, self.dita.first()) {
            out.push(Azione::Su(d.1));
        }
        self.dita.clear();
        self.stato = Stato::Fermo;
    }

    /// Da chiamare a ogni fotogramma: la pressione lunga scatta col dito ancora giù.
    /// Ritorna tra quanti secondi va richiamata.
    pub fn tempo(&mut self, ora: f64, out: &mut Vec<Azione>) -> Option<f64> {
        let Stato::Tocco { inizio, quando } = self.stato else { return None };
        let resta = PRESSIONE_LUNGA - (ora - quando);
        if resta > 0.0 {
            return Some(resta);
        }
        out.push(Azione::ClickDestro(inizio));
        self.stato = Stato::Ignora;
        None
    }

    fn coppia(&self) -> (Pos2, f32) {
        let (a, b) = (self.dita[0].1, self.dita[1].1);
        (a + (b - a) / 2.0, a.distance(b))
    }

    fn mosso(&mut self, pos: Pos2, ora: f64, out: &mut Vec<Azione>) {
        match self.stato {
            Stato::Tocco { inizio, quando } => {
                if inizio.distance(pos) > SOGLIA && ora - quando >= ATTESA_SECONDO {
                    out.extend([Azione::Giu(inizio), Azione::Muovi(pos)]);
                    self.stato = Stato::Trascina;
                }
            }
            Stato::Trascina => out.push(Azione::Muovi(pos)),
            Stato::Due { modo, centro, distanza } => {
                let (c, d) = self.coppia();
                match modo {
                    Modo::Incerto => {
                        let (apertura, spinta) = ((d - distanza).abs(), c.distance(centro));
                        // Le dita arrivano una alla volta: con una sola mossa apertura e spinta si
                        // somigliano, quindi per il pizzico serve un'apertura ben maggiore
                        let modo = if apertura > SOGLIA * 2.4 {
                            Modo::Zoom
                        } else if spinta > SOGLIA && spinta > apertura {
                            Modo::Scorri
                        } else {
                            return;
                        };
                        self.stato = Stato::Due { modo, centro: c, distanza: d };
                    }
                    Modo::Scorri => {
                        out.push(Azione::Scorri(c, c - centro));
                        self.stato = Stato::Due { modo, centro: c, distanza: d };
                    }
                    Modo::Zoom => {
                        out.push(Azione::Zoom(c, d.max(1.0) / distanza.max(1.0), c - centro));
                        self.stato = Stato::Due { modo, centro: c, distanza: d };
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    use TouchPhase::*;

    /// (dito, fase, x, y, secondi)
    fn prova(g: &mut Gesti, passi: &[(u64, TouchPhase, f32, f32, f64)]) -> Vec<Azione> {
        let mut out = Vec::new();
        for &(id, fase, x, y, t) in passi {
            g.tempo(t, &mut out);
            g.tocco(id, fase, pos2(x, y), t, &mut out);
        }
        out
    }

    #[test]
    fn tocco_e_doppio_tocco() {
        let mut g = Gesti::default();
        let out = prova(
            &mut g,
            &[
                (1, Start, 50.0, 50.0, 0.0),
                (1, Move, 54.0, 50.0, 0.05),
                (1, End, 54.0, 50.0, 0.1),
                (1, Start, 60.0, 55.0, 0.2),
                (1, End, 60.0, 55.0, 0.3),
                (1, Start, 60.0, 55.0, 2.0),
                (1, End, 60.0, 55.0, 2.1),
            ],
        );
        // Il secondo tocco cade dove il primo, il terzo (tardi) no
        let (a, b) = (pos2(50.0, 50.0), pos2(60.0, 55.0));
        assert_eq!(out, [Azione::Click(a), Azione::Click(a), Azione::Click(b)]);
    }

    #[test]
    fn pressione_lunga_una_volta_sola() {
        let mut g = Gesti::default();
        let mut out = prova(&mut g, &[(1, Start, 10.0, 10.0, 0.0)]);
        assert!(g.tempo(0.3, &mut out).is_some_and(|t| (t - 0.2).abs() < 1e-6));
        assert!(g.tempo(0.6, &mut out).is_none());
        out.extend(prova(&mut g, &[(1, Move, 90.0, 10.0, 0.7), (1, End, 90.0, 10.0, 0.8)]));
        assert_eq!(out, [Azione::ClickDestro(pos2(10.0, 10.0))]);
    }

    #[test]
    fn trascinamento() {
        let (a, b, c) = (pos2(10.0, 10.0), pos2(40.0, 10.0), pos2(80.0, 10.0));
        let mut g = Gesti::default();
        let out = prova(
            &mut g,
            &[
                (1, Start, a.x, a.y, 0.0),
                (1, Move, b.x, b.y, 0.1),
                (1, Move, c.x, c.y, 0.2),
                (1, End, c.x, c.y, 0.3),
            ],
        );
        assert_eq!(out, [Azione::Giu(a), Azione::Muovi(b), Azione::Muovi(c), Azione::Su(c)]);
        // Rapidissimo: arriva comunque intero
        let out =
            prova(&mut g, &[(1, Start, a.x, a.y, 5.0), (1, Move, b.x, b.y, 5.02), (1, End, b.x, b.y, 5.04)]);
        assert_eq!(out, [Azione::Giu(a), Azione::Muovi(b), Azione::Su(b)]);
    }

    #[test]
    fn due_dita_scorrono() {
        let mut g = Gesti::default();
        let mut passi = vec![(1, Start, 100.0, 100.0, 0.0), (2, Start, 160.0, 100.0, 0.02)];
        for n in 1..=20 {
            let (y, t) = (100.0 + n as f32 * 5.0, 0.02 + n as f64 * 0.016);
            passi.extend([(1, Move, 100.0, y, t), (2, Move, 160.0, y, t)]);
        }
        passi.extend([
            (1, End, 100.0, 200.0, 0.5),
            (2, Move, 160.0, 300.0, 0.6),
            (2, End, 160.0, 300.0, 0.7),
        ]);
        let out = prova(&mut g, &passi);
        let somma: f32 = out
            .iter()
            .map(|a| match a {
                Azione::Scorri(_, d) => d.y,
                altro => panic!("inatteso: {altro:?}"),
            })
            .sum();
        assert!((80.0..=100.0).contains(&somma), "{somma}");
    }

    #[test]
    fn pizzico() {
        let mut g = Gesti::default();
        let mut passi = vec![(1, Start, 100.0, 100.0, 0.0), (2, Start, 200.0, 100.0, 0.02)];
        for n in 1..=20 {
            let (d, t) = (n as f32 * 5.0, 0.02 + n as f64 * 0.016);
            passi.extend([(1, Move, 100.0 - d, 100.0, t), (2, Move, 200.0 + d, 100.0, t)]);
        }
        let out = prova(&mut g, &passi);
        let fattore: f32 = out
            .iter()
            .map(|a| match a {
                Azione::Zoom(_, f, _) => *f,
                altro => panic!("inatteso: {altro:?}"),
            })
            .product();
        assert!((2.0..=3.0).contains(&fattore), "{fattore}");
    }

    #[test]
    fn il_tasto_non_resta_premuto() {
        let inizio = [(1, Start, 0.0, 0.0, 0.0), (1, Move, 50.0, 0.0, 0.1)];
        for fine in [(1, Cancel, 50.0, 0.0, 0.2), (2, Start, 90.0, 0.0, 0.2)] {
            let mut g = Gesti::default();
            let mut out = prova(&mut g, &inizio);
            out.extend(prova(&mut g, &[fine]));
            assert_eq!(out.last(), Some(&Azione::Su(pos2(50.0, 0.0))));
        }
        // Un terzo dito annulla il gesto, poi si riparte puliti
        let mut g = Gesti::default();
        let tre = [(1, Start, 0.0, 0.0, 0.0), (2, Start, 50.0, 0.0, 0.0), (3, Start, 90.0, 0.0, 0.0)];
        assert!(prova(&mut g, &tre).is_empty());
        let via = [(1, End, 0.0, 0.0, 0.1), (2, End, 50.0, 0.0, 0.1), (3, End, 90.0, 0.0, 0.1)];
        assert!(prova(&mut g, &via).is_empty());
        assert_eq!(prova(&mut g, &[(1, Start, 5.0, 5.0, 1.0), (1, End, 5.0, 5.0, 1.1)]).len(), 1);
    }
}

//! The routing codes of the card: which code makes an output or a record
//! channel carry which source (protocol §8).

use super::{BusKind, InputKind, MonitorRole, OutKind, Output, Profile};

impl Profile {
    /// The codes of the Main mix as this output hears it, left and right.
    fn main_codes(&self, o: &Output) -> Option<[u8; 2]> {
        let r = &self.file.routing.out;
        match (o.kind, o.monitor_role) {
            (OutKind::Line, MonitorRole::Alt) => r.alt,
            (OutKind::Line, _) => r.main.line,
            (OutKind::Phones, _) => r.main.phones,
        }
    }

    /// The codes of the Main mix as this output plays it, left and right.
    pub fn main_out_codes(&self, output: &str) -> Option<[u8; 2]> {
        self.main_codes(self.output(output)?)
    }

    /// The codes that make this output play a mix, left and right.
    pub fn mix_out_codes(&self, output: &str, mix: &str) -> Option<[u8; 2]> {
        match self.bus(mix)?.kind {
            BusKind::Main => self.main_out_codes(output),
            BusKind::Cue => self.file.routing.out.cue.get(mix).copied(),
        }
    }

    /// The code of a cue mix summed to mono.
    pub fn mono_sum_code(&self, mix: &str) -> Option<u8> {
        self.file.routing.out.mono_sum.get(mix).copied()
    }

    /// The code of one computer channel, by input key.
    pub fn computer_channel_code(&self, input: &str) -> Option<u8> {
        self.input(input).filter(|i| i.kind == InputKind::Daw)?.source_code.get()
    }

    /// The cue solo value that plays this mix (protocol §9): 1 for the
    /// first cue, 2 for the second.
    pub fn solo_code(&self, mix: &str) -> Option<u8> {
        let k = self.file.buses.iter().filter(|b| b.kind == BusKind::Cue).position(|b| b.key == mix)?;
        u8::try_from(k + 1).ok().filter(|v| *v <= 2)
    }

    /// Record routing codes per channel; `loopback` is the mix or Computer
    /// pair the loop-back channels carry.
    pub fn rec_codes(&self, loopback: Option<&str>) -> Vec<Option<u8>> {
        let r = &self.file.routing.rec;
        let mut codes = vec![None; usize::from(r.channels)];
        // Channels in front of the loopback carry the hardware inputs in order.
        let hw: Vec<u8> = self.file.inputs.iter().filter(|i| i.kind != InputKind::Daw).filter_map(|i| i.source_code.get()).collect();
        let lb = r.loopback_cn.map(|c| [usize::from(c[0]), usize::from(c[1])]);
        let mut k = 0;
        for (ch, slot) in codes.iter_mut().enumerate() {
            if lb.is_some_and(|l| l.contains(&ch)) {
                continue;
            }
            *slot = hw.get(k).copied();
            k += 1;
        }
        if let Some(l) = lb {
            let pair = match loopback {
                // "Mics only": the card has no silent code (0xff plays a
                // constant −12 dBFS, protocol §8), so the channels keep Main
                // and the PipeWire node of the pair is muted instead (spec §7).
                None => r.main,
                Some(m) => match self.bus(m).map(|b| b.kind) {
                    Some(BusKind::Main) => r.main,
                    Some(BusKind::Cue) => r.cue.get(m).copied(),
                    // A Computer pair, straight from playback.
                    None => self.computer_pair_codes(m),
                },
            };
            if let Some(c) = pair {
                codes[l[0]] = Some(c[0]);
                codes[l[1]] = Some(c[1]);
            }
        }
        codes
    }

    /// The source codes of a Computer pair, left and right.
    pub fn computer_pair_codes(&self, pair: &str) -> Option<[u8; 2]> {
        let x = self.file.pairs.iter().find(|x| x.key == pair)?;
        Some([self.computer_channel_code(x.inputs.first()?)?, self.computer_channel_code(x.inputs.get(1)?)?])
    }
}

//! The named PipeWire nodes (spec §7): the config the daemon writes from
//! the model's names.
//!
//! PipeWire takes a node's description only when the node is created, and
//! recreating a node moves the applications playing into it to the
//! default output. So a rename rewrites the config, and the new names
//! appear when PipeWire restarts.

use std::path::PathBuf;

use crate::desk::Desk;
use crate::profile::{InputKind, Profile};

#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    /// Applications play into it; it feeds two USB playback channels.
    Playback { aux: [u8; 2] },
    /// One USB record channel as a microphone.
    Mic { aux: u8 },
    /// Two USB record channels: the mix sent to the computer.
    Record { aux: [u8; 2] },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// `audient_desk.<key>`, stable across renames.
    pub name: String,
    pub description: String,
    pub role: Role,
}

pub const PREFIX: &str = "audient_desk.";
/// The node of the mix sent to the computer, which "Mics only" mutes.
pub const MIX_RECORDING: &str = "audient_desk.mix_recording";

impl Node {
    /// The name without the prefix: the key of the pair or input in the
    /// model, or `mix_recording`.
    pub fn key(&self) -> &str {
        self.name.strip_prefix(PREFIX).unwrap_or(&self.name)
    }
}

/// The nodes the model names: a playback node per computer pair, one per
/// mic, and Mix recording.
pub fn nodes(p: &Profile, d: &Desk) -> Vec<Node> {
    let mut v = Vec::new();
    for pair in &p.file.pairs {
        let chans: Vec<u8> =
            pair.inputs.iter().filter_map(|i| p.input(i)).filter(|i| i.kind == InputKind::Daw).filter_map(|i| i.usb_channel).collect();
        if let [l, r] = chans[..] {
            let description = d.pair(&pair.key).map(|x| x.name.clone()).unwrap_or_else(|| pair.label.clone());
            v.push(Node { name: format!("{PREFIX}{}", pair.key), description, role: Role::Playback { aux: [l, r] } });
        }
    }
    // Record channels 1.. carry the analogue inputs in order (protocol §8).
    for (k, i) in p.file.inputs.iter().filter(|i| i.kind == InputKind::Analogue).enumerate() {
        let description = d.input_idx(&i.key).map(|x| d.inputs[x].name.clone()).unwrap_or_else(|| i.label.clone());
        v.push(Node { name: format!("{PREFIX}{}", i.key), description, role: Role::Mic { aux: k as u8 } });
    }
    if let Some([l, r]) = p.file.routing.rec.loopback_cn {
        v.push(Node { name: MIX_RECORDING.into(), description: "Mix recording".into(), role: Role::Record { aux: [l, r] } });
    }
    v
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The PipeWire config with these nodes on the card's Pro Audio nodes.
pub fn render(p: &Profile, nodes: &[Node]) -> Option<String> {
    let card = p.file.device.pipewire_card.as_ref()?;
    let out = format!("alsa_output.{card}.pro-output-0");
    let inp = format!("alsa_input.{card}.pro-input-0");
    let mut s = String::from(
        "# Written by audient-desk from the names in the mixer (spec §7); it is\n\
         # rewritten on every rename. Changes apply when PipeWire restarts.\n\
         context.modules = [\n",
    );
    for n in nodes {
        let (channels, capture, playback) = match &n.role {
            Role::Playback { aux } => (
                2,
                format!("node.name = {} media.class = \"Audio/Sink\" audio.position = [ FL FR ]", quote(&n.name)),
                format!(
                    "node.name = {} target.object = {} audio.position = [ AUX{} AUX{} ] stream.dont-remix = true node.passive = true",
                    quote(&format!("{}.out", n.name)),
                    quote(&out),
                    aux[0],
                    aux[1]
                ),
            ),
            Role::Mic { aux } => (
                1,
                format!(
                    "node.name = {} target.object = {} audio.position = [ AUX{aux} ] stream.dont-remix = true node.passive = true",
                    quote(&format!("{}.in", n.name)),
                    quote(&inp)
                ),
                format!("node.name = {} media.class = \"Audio/Source\" audio.position = [ MONO ]", quote(&n.name)),
            ),
            Role::Record { aux } => (
                2,
                format!(
                    "node.name = {} target.object = {} audio.position = [ AUX{} AUX{} ] stream.dont-remix = true node.passive = true",
                    quote(&format!("{}.in", n.name)),
                    quote(&inp),
                    aux[0],
                    aux[1]
                ),
                format!("node.name = {} media.class = \"Audio/Source\" audio.position = [ FL FR ]", quote(&n.name)),
            ),
        };
        s += &format!(
            "  {{ name = libpipewire-module-loopback\n    args = {{\n      node.description = {}\n      audio.channels = {channels}\n      capture.props = {{ {capture} }}\n      playback.props = {{ {playback} }}\n    }}\n  }}\n",
            quote(&n.description)
        );
    }
    s += "]\n";
    Some(s)
}

/// Where the user's PipeWire reads drop-in configs.
pub fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("pipewire/pipewire.conf.d/50-audient-desk.conf"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::ops::{Op, apply};
    use crate::profile::by_model;

    #[test]
    fn nodes_follow_the_names_and_the_config_quotes_them() {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        apply(&p, &mut d, &Op::RenamePair { pair: "computer34".into(), name: "Game \"loud\"".into() }).unwrap();
        let n = nodes(&p, &d);
        let names: Vec<&str> = n.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "audient_desk.computer12",
                "audient_desk.computer34",
                "audient_desk.computer56",
                "audient_desk.mic1",
                "audient_desk.mic2",
                "audient_desk.mix_recording"
            ]
        );
        assert_eq!(n[1].role, Role::Playback { aux: [2, 3] });
        assert_eq!(n[4].role, Role::Mic { aux: 1 });
        assert_eq!(n[5].role, Role::Record { aux: [10, 11] });
        let conf = render(&p, &n).unwrap();
        assert!(conf.contains("node.description = \"Game \\\"loud\\\"\""), "{conf}");
        assert!(conf.contains("target.object = \"alsa_output.usb-Audient_Audient_iD14-00.pro-output-0\""));
        assert!(conf.contains("audio.position = [ AUX10 AUX11 ]"));
    }
}

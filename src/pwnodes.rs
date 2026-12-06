//! The named PipeWire nodes (spec §7): the config the daemon writes from
//! the model's names, and what the PipeWire graph says about them.
//!
//! PipeWire takes a node's description only when the node is created, and
//! recreating a node moves the applications playing into it to the
//! default output. So a rename rewrites the config, and the new names
//! appear when PipeWire restarts.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
        v.push(Node { name: format!("{PREFIX}mix_recording"), description: "Mix recording".into(), role: Role::Record { aux: [l, r] } });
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

/// What the PipeWire graph shows of the card and our nodes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Graph {
    /// The card's active profile, e.g. `pro-audio`.
    pub profile: Option<String>,
    /// Our nodes by name: the description PipeWire runs with, and the
    /// applications playing into or recording from it.
    pub nodes: BTreeMap<String, NodeSeen>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NodeSeen {
    pub description: String,
    pub apps: Vec<String>,
}

/// A node as the registry announces it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeObj {
    pub name: String,
    pub description: String,
    pub app: Option<String>,
    pub media_class: String,
    /// From the node's Props, once they came; only Mix recording's are read.
    pub mute: Option<bool>,
}

/// The PipeWire graph as far as the daemon follows it, filled from the
/// registry's events. Kept apart from libpipewire so it can be tested.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Device id → its `device.name` and active profile: `None` until
    /// the profile came, which is after the registry announced it.
    pub devices: BTreeMap<u32, (String, Option<Option<String>>)>,
    pub nodes: BTreeMap<u32, NodeObj>,
    /// Link id → (output node, input node).
    pub links: BTreeMap<u32, (u32, u32)>,
    /// The registry's first listing is complete: a node not in it is absent.
    pub synced: bool,
}

impl Model {
    pub fn remove(&mut self, id: u32) {
        self.devices.remove(&id);
        self.nodes.remove(&id);
        self.links.remove(&id);
    }

    pub fn node_named(&self, name: &str) -> Option<(u32, &NodeObj)> {
        self.nodes.iter().find(|(_, n)| n.name == name).map(|(id, n)| (*id, n))
    }

    /// What the window shows of the card `card` (its `alsa_card.` suffix)
    /// and our nodes; `None` while the card's profile is on its way, so
    /// that the card does not flash up as missing from PipeWire.
    pub fn graph(&self, card: &str) -> Option<Graph> {
        let mut g = Graph::default();
        let card_name = format!("alsa_card.{card}");
        if let Some((_, p)) = self.devices.values().find(|(n, _)| *n == card_name) {
            g.profile = p.clone()?;
        }
        let app_of = |id: u32| -> Option<String> {
            let n = self.nodes.get(&id)?;
            n.app.clone().or_else(|| Some(n.description.clone()).filter(|d| !d.is_empty())).or_else(|| Some(n.name.clone()))
        };
        for (&id, n) in &self.nodes {
            if !n.name.starts_with(PREFIX) || n.name.ends_with(".in") || n.name.ends_with(".out") {
                continue;
            }
            let sink = n.media_class.contains("Sink");
            let mut apps: Vec<String> = self
                .links
                .values()
                .filter_map(|&(from, to)| {
                    if sink && to == id {
                        app_of(from)
                    } else if !sink && from == id {
                        app_of(to)
                    } else {
                        None
                    }
                })
                .collect();
            apps.sort();
            apps.dedup();
            g.nodes.insert(n.name.clone(), NodeSeen { description: n.description.clone(), apps });
        }
        Some(g)
    }
}

/// What to do about a wanted mute of a node, given the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuteStep {
    /// The node has the wanted state, or is known absent: who waits for
    /// it waits no longer.
    Done,
    /// Its state is not known yet, or a request is on its way.
    Wait,
    /// Ask PipeWire to set the node's mute.
    Set(u32, bool),
}

/// `sent`: the last request not yet answered by a Props event.
pub fn mute_step(m: &Model, connected: bool, name: &str, want: bool, sent: Option<(u32, bool)>) -> MuteStep {
    if !connected {
        return MuteStep::Done;
    }
    match m.node_named(name) {
        None if m.synced => MuteStep::Done,
        None => MuteStep::Wait,
        Some((_, n)) if n.mute == Some(want) => MuteStep::Done,
        Some((_, n)) if n.mute.is_none() => MuteStep::Wait,
        Some((id, _)) if sent == Some((id, want)) => MuteStep::Wait,
        Some((id, _)) => MuteStep::Set(id, want),
    }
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

    fn node(name: &str, description: &str, app: Option<&str>, class: &str) -> NodeObj {
        NodeObj { name: name.into(), description: description.into(), app: app.map(Into::into), media_class: class.into(), mute: None }
    }

    #[test]
    fn the_graph_names_the_apps_on_each_node() {
        let mut m = Model::default();
        m.devices.insert(30, ("alsa_card.usb-X".into(), None));
        m.devices.insert(31, ("alsa_card.other".into(), Some(Some("off".into()))));
        m.nodes.insert(40, node("audient_desk.computer34", "Game", None, "Audio/Sink"));
        m.nodes.insert(41, node("audient_desk.computer34.out", "Game", None, "Stream/Output/Audio"));
        m.nodes.insert(50, node("audient_desk.mic1", "MV7", None, "Audio/Source"));
        m.nodes.insert(60, node("game-stream", "", Some("Factorio"), "Stream/Output/Audio"));
        m.nodes.insert(61, node("rec", "", Some("Discord"), "Stream/Input/Audio"));
        m.links.insert(70, (60, 40));
        // One link per channel: the app is listed once.
        m.links.insert(71, (60, 40));
        m.links.insert(72, (50, 61));
        assert_eq!(m.graph("usb-X"), None, "the card's profile has not come yet");
        m.devices.get_mut(&30).unwrap().1 = Some(Some("pro-audio".into()));
        let g = m.graph("usb-X").unwrap();
        assert_eq!(g.profile.as_deref(), Some("pro-audio"));
        assert_eq!(g.nodes.len(), 2, "loopback halves are not listed");
        assert_eq!(g.nodes["audient_desk.computer34"], NodeSeen { description: "Game".into(), apps: vec!["Factorio".into()] });
        assert_eq!(g.nodes["audient_desk.mic1"].apps, ["Discord"]);
        m.remove(72);
        assert!(m.graph("usb-X").unwrap().nodes["audient_desk.mic1"].apps.is_empty());
        assert_eq!(m.graph("usb-Y").unwrap().profile, None, "a card PipeWire does not have");
    }

    #[test]
    fn a_mute_waits_for_the_node_and_its_props() {
        const N: &str = "audient_desk.mix_recording";
        let mut m = Model::default();
        // PipeWire not running: nothing to mute, nobody waits.
        assert_eq!(mute_step(&m, false, N, true, None), MuteStep::Done);
        // The first listing is still coming: the node may be in it.
        assert_eq!(mute_step(&m, true, N, true, None), MuteStep::Wait);
        m.synced = true;
        assert_eq!(mute_step(&m, true, N, true, None), MuteStep::Done, "absent after the listing");
        m.nodes.insert(9, node(N, "Mix recording", None, "Audio/Source"));
        assert_eq!(mute_step(&m, true, N, true, None), MuteStep::Wait, "its Props are not in yet");
        m.nodes.get_mut(&9).unwrap().mute = Some(false);
        assert_eq!(mute_step(&m, true, N, true, None), MuteStep::Set(9, true));
        assert_eq!(mute_step(&m, true, N, true, Some((9, true))), MuteStep::Wait, "asked once until PipeWire answers");
        m.nodes.get_mut(&9).unwrap().mute = Some(true);
        assert_eq!(mute_step(&m, true, N, true, Some((9, true))), MuteStep::Done);
        // Anything may unmute it later: it is muted again.
        m.nodes.get_mut(&9).unwrap().mute = Some(false);
        assert_eq!(mute_step(&m, true, N, true, None), MuteStep::Set(9, true));
        // Letting it through is a request of its own.
        assert_eq!(mute_step(&m, true, N, false, Some((9, true))), MuteStep::Done);
        m.nodes.get_mut(&9).unwrap().mute = Some(true);
        assert_eq!(mute_step(&m, true, N, false, Some((9, true))), MuteStep::Set(9, false));
    }
}

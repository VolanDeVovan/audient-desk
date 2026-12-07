//! What the PipeWire graph says about the card and the named nodes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::nodes::PREFIX;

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

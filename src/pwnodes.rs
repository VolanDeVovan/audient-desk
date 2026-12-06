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
use serde_json::Value;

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

/// Read `pw-dump` output.
pub fn parse_graph(dump: &Value, card: &str) -> Graph {
    let objs = dump.as_array().map(Vec::as_slice).unwrap_or_default();
    let props =
        |o: &Value, k: &str| o.pointer(&format!("/info/props/{}", k.replace('/', "~1"))).and_then(Value::as_str).map(str::to_string);
    let mut g = Graph::default();
    let card_name = format!("alsa_card.{card}");
    for o in objs {
        if o.get("type").and_then(Value::as_str) == Some("PipeWire:Interface:Device")
            && props(o, "device.name").as_deref() == Some(card_name.as_str())
        {
            g.profile = o.pointer("/info/params/Profile/0/name").and_then(Value::as_str).map(str::to_string);
        }
    }
    let nodes: BTreeMap<u64, &Value> = objs
        .iter()
        .filter(|o| o.get("type").and_then(Value::as_str) == Some("PipeWire:Interface:Node"))
        .filter_map(|o| Some((o.get("id")?.as_u64()?, o)))
        .collect();
    let app_of = |id: u64| -> Option<String> {
        let o = nodes.get(&id)?;
        props(o, "application.name").or_else(|| props(o, "node.description")).or_else(|| props(o, "node.name"))
    };
    let links: Vec<(u64, u64)> = objs
        .iter()
        .filter(|o| o.get("type").and_then(Value::as_str) == Some("PipeWire:Interface:Link"))
        .filter_map(|o| Some((o.pointer("/info/output-node-id")?.as_u64()?, o.pointer("/info/input-node-id")?.as_u64()?)))
        .collect();
    for (&id, o) in &nodes {
        let Some(name) = props(o, "node.name").filter(|n| n.starts_with(PREFIX) && !n.ends_with(".in") && !n.ends_with(".out")) else {
            continue;
        };
        let sink = props(o, "media.class").is_some_and(|c| c.contains("Sink"));
        let mut apps: Vec<String> = links
            .iter()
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
        g.nodes.insert(name, NodeSeen { description: props(o, "node.description").unwrap_or_default(), apps });
    }
    g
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

    #[test]
    fn the_graph_names_the_apps_on_each_node() {
        let dump = serde_json::json!([
            { "id": 30, "type": "PipeWire:Interface:Device", "info": { "props": { "device.name": "alsa_card.usb-X" }, "params": { "Profile": [ { "name": "pro-audio" } ] } } },
            { "id": 40, "type": "PipeWire:Interface:Node", "info": { "props": { "node.name": "audient_desk.computer34", "node.description": "Game", "media.class": "Audio/Sink" } } },
            { "id": 41, "type": "PipeWire:Interface:Node", "info": { "props": { "node.name": "audient_desk.computer34.out" } } },
            { "id": 50, "type": "PipeWire:Interface:Node", "info": { "props": { "node.name": "audient_desk.mic1", "node.description": "MV7", "media.class": "Audio/Source" } } },
            { "id": 60, "type": "PipeWire:Interface:Node", "info": { "props": { "node.name": "game-stream", "application.name": "Factorio" } } },
            { "id": 61, "type": "PipeWire:Interface:Node", "info": { "props": { "node.name": "rec", "application.name": "Discord" } } },
            { "id": 70, "type": "PipeWire:Interface:Link", "info": { "output-node-id": 60, "input-node-id": 40 } },
            { "id": 71, "type": "PipeWire:Interface:Link", "info": { "output-node-id": 60, "input-node-id": 40 } },
            { "id": 72, "type": "PipeWire:Interface:Link", "info": { "output-node-id": 50, "input-node-id": 61 } }
        ]);
        let g = parse_graph(&dump, "usb-X");
        assert_eq!(g.profile.as_deref(), Some("pro-audio"));
        assert_eq!(g.nodes.len(), 2, "loopback halves are not listed");
        assert_eq!(g.nodes["audient_desk.computer34"], NodeSeen { description: "Game".into(), apps: vec!["Factorio".into()] });
        assert_eq!(g.nodes["audient_desk.mic1"].apps, ["Discord"]);
    }
}

//! The PipeWire side, on its own thread (spec §7): follows the graph for
//! the window and keeps the Mix recording node muted for "Mics only".
//!
//! A libpipewire client: the registry announces devices, nodes and links
//! as they come and go, so a node that appears late (WirePlumber starts
//! after the daemon at login) or comes back after a PipeWire restart is
//! seen at once, and its Props say whether the mute holds. When PipeWire
//! goes away the connection is dropped and tried again.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use pipewire as pw;
use pw::spa;
use pw::types::ObjectType;
use spa::param::ParamType;
use spa::pod::deserialize::PodDeserializer;
use spa::pod::serialize::PodSerializer;
use spa::pod::{Object, Pod, Property, PropertyFlags, Value};

use crate::neighbours::MIX_RECORDING_NODE;
use crate::pwnodes::{Graph, Model, MuteStep, NodeObj, mute_step};

/// How long to wait before connecting again when PipeWire is not there.
const RETRY: Duration = Duration::from_secs(2);

type Ack = Box<dyn FnOnce() + Send>;

enum Cmd {
    /// The wanted mute, and who waits for it to hold (or for the node to
    /// be known absent).
    MuteMixRecording(bool, Option<Ack>),
    /// The card's PipeWire name, once a card is open.
    Card(String),
}

pub struct PipeWire {
    tx: pw::channel::Sender<Cmd>,
}

impl PipeWire {
    pub fn spawn(graph: impl Fn(Graph) + Send + 'static) -> PipeWire {
        let (tx, rx) = pw::channel::channel();
        std::thread::Builder::new().name("audient-pipewire".into()).spawn(move || run(rx, Box::new(graph))).expect("spawn pipewire thread");
        PipeWire { tx }
    }

    /// Mute the Mix recording node (`true`) or let it through.
    pub fn mute_mix_recording(&self, on: bool) {
        let _ = self.tx.send(Cmd::MuteMixRecording(on, None));
    }

    /// Mute the node and call `ack` once it is muted or known absent.
    pub fn mute_then(&self, ack: Ack) {
        let _ = self.tx.send(Cmd::MuteMixRecording(true, Some(ack)));
    }

    pub fn card(&self, name: &str) {
        let _ = self.tx.send(Cmd::Card(name.into()));
    }
}

/// A bound proxy and its listener: dropping them unbinds.
enum Bound {
    Node { proxy: pw::node::Node, _listener: pw::node::NodeListener },
    Device { _proxy: pw::device::Device, _listener: pw::device::DeviceListener },
}

struct State {
    report: Box<dyn Fn(Graph)>,
    want: Option<bool>,
    acks: Vec<Ack>,
    card: Option<String>,
    model: Model,
    connected: bool,
    /// The last mute asked for and not yet answered by the node's Props.
    sent: Option<(u32, bool)>,
    last: Option<Graph>,
    bound: BTreeMap<u32, Bound>,
}

fn run(rx: pw::channel::Receiver<Cmd>, report: Box<dyn Fn(Graph)>) {
    pw::init();
    let state = Rc::new(RefCell::new(State {
        report,
        want: None,
        acks: Vec::new(),
        card: None,
        model: Model::default(),
        connected: false,
        sent: None,
        last: None,
        bound: BTreeMap::new(),
    }));
    let mut rx = rx;
    let mut warned = false;
    loop {
        let main_loop = match pw::main_loop::MainLoopRc::new(None) {
            Ok(l) => l,
            Err(e) => {
                tracing::error!("PipeWire main loop: {e}; the graph is not followed");
                return;
            }
        };
        let st = Rc::downgrade(&state);
        let attached = rx.attach(main_loop.loop_(), move |cmd| {
            let Some(st) = st.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                match cmd {
                    Cmd::MuteMixRecording(on, ack) => {
                        if s.want != Some(on) {
                            s.sent = None;
                        }
                        s.want = Some(on);
                        s.acks.extend(ack);
                    }
                    Cmd::Card(c) => s.card = Some(c),
                }
            }
            update(&st);
        });
        let conn = match connect(&main_loop, &state) {
            Ok(c) => {
                warned = false;
                tracing::info!("connected to PipeWire");
                Some(c)
            }
            Err(e) => {
                if !warned {
                    tracing::warn!("connecting to PipeWire: {e}; trying again every {} s", RETRY.as_secs());
                    warned = true;
                }
                None
            }
        };
        let ml = main_loop.downgrade();
        let retry = main_loop.loop_().add_timer(move |_| {
            if let Some(m) = ml.upgrade() {
                m.quit();
            }
        });
        if conn.is_none() {
            let _ = retry.update_timer(Some(RETRY), None);
        }
        update(&state);
        main_loop.run();
        // Disconnected: proxies go before the core they belong to.
        {
            let mut s = state.borrow_mut();
            s.bound.clear();
            s.model = Model::default();
            s.connected = false;
            s.sent = None;
        }
        drop(conn);
        drop(retry);
        rx = attached.deattach();
        update(&state);
    }
}

/// The connection; dropping it disconnects.
struct Conn {
    _reg_listener: pw::registry::Listener,
    _core_listener: pw::core::Listener,
    _registry: pw::registry::RegistryRc,
    _core: pw::core::CoreRc,
    _context: pw::context::ContextRc,
}

fn connect(main_loop: &pw::main_loop::MainLoopRc, state: &Rc<RefCell<State>>) -> Result<Conn, pw::Error> {
    let context = pw::context::ContextRc::new(main_loop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    // Answered after the registry has listed what exists now.
    let listed = core.sync(0)?;

    let st = Rc::downgrade(state);
    let ml = main_loop.downgrade();
    let core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE
                && seq == listed
                && let Some(st) = st.upgrade()
            {
                st.borrow_mut().model.synced = true;
                update(&st);
            }
        })
        .error(move |id, _seq, res, message| {
            if id == pw::core::PW_ID_CORE {
                // The connection is gone (PipeWire stopped or restarts).
                tracing::warn!("PipeWire: {message} ({res}); reconnecting");
                if let Some(m) = ml.upgrade() {
                    m.quit();
                }
            } else {
                tracing::warn!("PipeWire object {id}: {message} ({res})");
            }
        })
        .register();

    let st = Rc::downgrade(state);
    let st_rm = Rc::downgrade(state);
    let reg = registry.downgrade();
    let reg_listener = registry
        .add_listener_local()
        .global(move |g| {
            let (Some(st), Some(reg)) = (st.upgrade(), reg.upgrade()) else { return };
            on_global(&st, &reg, g);
        })
        .global_remove(move |id| {
            let Some(st) = st_rm.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                s.model.remove(id);
                s.bound.remove(&id);
                if s.sent.is_some_and(|(n, _)| n == id) {
                    s.sent = None;
                }
            }
            update(&st);
        })
        .register();

    state.borrow_mut().connected = true;
    Ok(Conn { _reg_listener: reg_listener, _core_listener: core_listener, _registry: registry, _core: core, _context: context })
}

fn on_global(st: &Rc<RefCell<State>>, reg: &pw::registry::RegistryRc, g: &pw::registry::GlobalObject<&spa::utils::dict::DictRef>) {
    let prop = |k: &str| g.props.and_then(|p| p.get(k)).map(str::to_string);
    let id = g.id;
    match g.type_ {
        ObjectType::Node => {
            let name = prop("node.name").unwrap_or_default();
            let node = NodeObj {
                description: prop("node.description").unwrap_or_default(),
                app: prop("application.name"),
                media_class: prop("media.class").unwrap_or_default(),
                mute: None,
                name,
            };
            let watch = node.name == MIX_RECORDING_NODE;
            st.borrow_mut().model.nodes.insert(id, node);
            if watch {
                match reg.bind::<pw::node::Node, _>(g) {
                    Ok(proxy) => {
                        let w = Rc::downgrade(st);
                        let listener = proxy
                            .add_listener_local()
                            .param(move |_seq, kind, _index, _next, pod| {
                                if kind == ParamType::Props
                                    && let Some(Value::Bool(m)) = pod.and_then(|p| pod_prop(p, spa::sys::SPA_PROP_mute))
                                {
                                    on_mute(&w, id, m);
                                }
                            })
                            .register();
                        proxy.subscribe_params(&[ParamType::Props]);
                        st.borrow_mut().bound.insert(id, Bound::Node { proxy, _listener: listener });
                    }
                    Err(e) => tracing::warn!("binding {MIX_RECORDING_NODE}: {e}"),
                }
            }
        }
        ObjectType::Device => {
            let name = prop("device.name").unwrap_or_default();
            let alsa = name.starts_with("alsa_card.");
            // Only ALSA cards are bound for their profile; the others have
            // none the window asks about.
            st.borrow_mut().model.devices.insert(id, (name, if alsa { None } else { Some(None) }));
            if alsa {
                match reg.bind::<pw::device::Device, _>(g) {
                    Ok(proxy) => {
                        let w = Rc::downgrade(st);
                        let listener = proxy
                            .add_listener_local()
                            .param(move |_seq, kind, _index, _next, pod| {
                                if kind != ParamType::Profile {
                                    return;
                                }
                                let profile = match pod.and_then(|p| pod_prop(p, spa::sys::SPA_PARAM_PROFILE_name)) {
                                    Some(Value::String(s)) => Some(s),
                                    _ => None,
                                };
                                on_profile(&w, id, profile);
                            })
                            .register();
                        proxy.subscribe_params(&[ParamType::Profile]);
                        st.borrow_mut().bound.insert(id, Bound::Device { _proxy: proxy, _listener: listener });
                    }
                    Err(e) => {
                        tracing::warn!("binding a PipeWire device: {e}");
                        if let Some(d) = st.borrow_mut().model.devices.get_mut(&id) {
                            d.1 = Some(None);
                        }
                    }
                }
            }
        }
        ObjectType::Link => {
            let node = |k: &str| prop(k).and_then(|v| v.parse::<u32>().ok());
            if let (Some(out), Some(inp)) = (node("link.output.node"), node("link.input.node")) {
                st.borrow_mut().model.links.insert(id, (out, inp));
            }
        }
        _ => return,
    }
    update(st);
}

fn on_mute(st: &Weak<RefCell<State>>, id: u32, mute: bool) {
    let Some(st) = st.upgrade() else { return };
    {
        let mut s = st.borrow_mut();
        if let Some(n) = s.model.nodes.get_mut(&id) {
            n.mute = Some(mute);
        }
        if s.sent.is_some_and(|(n, _)| n == id) {
            s.sent = None;
        }
    }
    update(&st);
}

fn on_profile(st: &Weak<RefCell<State>>, id: u32, profile: Option<String>) {
    let Some(st) = st.upgrade() else { return };
    if let Some(d) = st.borrow_mut().model.devices.get_mut(&id) {
        d.1 = Some(profile);
    }
    update(&st);
}

/// After any change: report the graph if it changed, and move the mute
/// towards what is wanted.
fn update(st: &Rc<RefCell<State>>) {
    let mut done = Vec::new();
    {
        let s = &mut *st.borrow_mut();
        let graph = match (&s.card, s.connected, s.model.synced) {
            (Some(card), true, true) => s.model.graph(card),
            // PipeWire is not there: neither is the card in it.
            (Some(_), false, _) => Some(Graph::default()),
            _ => None,
        };
        if let Some(g) = graph
            && s.last.as_ref() != Some(&g)
        {
            s.last = Some(g.clone());
            (s.report)(g);
        }
        if let Some(on) = s.want {
            match mute_step(&s.model, s.connected, MIX_RECORDING_NODE, on, s.sent) {
                MuteStep::Done => done = std::mem::take(&mut s.acks),
                MuteStep::Wait => {}
                MuteStep::Set(id, on) => match (s.bound.get(&id), mute_pod(on)) {
                    (Some(Bound::Node { proxy: node, .. }), Some(bytes)) => {
                        if let Some(pod) = Pod::from_bytes(&bytes) {
                            node.set_param(ParamType::Props, 0, pod);
                            s.sent = Some((id, on));
                        }
                    }
                    _ => tracing::warn!("could not {} {MIX_RECORDING_NODE}", if on { "mute" } else { "unmute" }),
                },
            }
        }
    }
    // Outside the borrow: an ack may do anything.
    for a in done {
        a();
    }
}

/// One property of an object pod (Props, Profile).
fn pod_prop(pod: &Pod, key: u32) -> Option<Value> {
    let (_, v) = PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(o) = v else { return None };
    o.properties.into_iter().find(|p| p.key == key).map(|p| p.value)
}

/// Props with only the mute in it.
fn mute_pod(on: bool) -> Option<Vec<u8>> {
    let v = Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: spa::sys::SPA_PARAM_Props,
        properties: vec![Property { key: spa::sys::SPA_PROP_mute, flags: PropertyFlags::empty(), value: Value::Bool(on) }],
    });
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &v).ok().map(|(c, _)| c.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mute_pod_reads_back() {
        for on in [true, false] {
            let bytes = mute_pod(on).unwrap();
            let pod = Pod::from_bytes(&bytes).unwrap();
            assert_eq!(pod_prop(pod, spa::sys::SPA_PROP_mute), Some(Value::Bool(on)));
            assert_eq!(pod_prop(pod, spa::sys::SPA_PROP_volume), None);
        }
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use std::sync::mpsc;

    /// The node's mute as `pw-dump` shows it: an outside witness.
    fn dumped_mute() -> Option<bool> {
        let out = std::process::Command::new("pw-dump").output().ok()?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        v.as_array()?
            .iter()
            .find(|o| o.pointer("/info/props/node.name").and_then(|n| n.as_str()) == Some(MIX_RECORDING_NODE))?
            .pointer("/info/params/Props/0/mute")?
            .as_bool()
    }

    /// Against the PipeWire of this session; touches no card, only the
    /// Mix recording node, and leaves it as it found it:
    /// `cargo test --lib live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_graph_and_mute() {
        let before = dumped_mute().expect("the Mix recording node in PipeWire");
        let (tx, rx) = mpsc::channel();
        let pw = PipeWire::spawn(move |g| {
            let _ = tx.send(g);
        });
        pw.card("usb-Audient_Audient_iD14-00");
        let g = rx.recv_timeout(Duration::from_secs(5)).expect("a graph");
        println!("{g:#?}");
        assert_eq!(g.profile.as_deref(), Some("pro-audio"));
        assert!(g.nodes.contains_key(MIX_RECORDING_NODE));
        let (atx, arx) = mpsc::channel();
        let t = std::time::Instant::now();
        pw.mute_then(Box::new(move || {
            let _ = atx.send(());
        }));
        arx.recv_timeout(Duration::from_secs(5)).expect("the mute confirmed");
        println!("muted in {:?}", t.elapsed());
        let muted = dumped_mute();
        pw.mute_mix_recording(before);
        std::thread::sleep(Duration::from_millis(500));
        let after = dumped_mute();
        assert_eq!((muted, after), (Some(true), Some(before)));
    }
}

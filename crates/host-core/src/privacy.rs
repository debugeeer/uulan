//! The privacy screen's state machine, written once: requests are done in order on a thread of
//! the session's own (熄屏 takes seconds, and the viewer's input must not wait), the newest only
//! when several are waiting, each answered with the state it left. The picture for the cover
//! arrives in chunks (T_PRIVACY_IMAGE).

use crate::log;
use crate::platform::Privacy;
use crate::session::SessionLink;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, Weak};
use uulan_core::config::{picture_kind, PRIVACY_IMAGE_MAX};
use uulan_core::proto::*;

/// A request: PRIVACY_MODE_*, or `OFF_AT_HOST`, with the viewer's screen for 熄屏 (超级屏).
type Req = (u8, Option<(u16, u16, u16)>);

/// The shortcut typed at the host (the viewer is told PRIVACY_OFF_AT_HOST).
const OFF_AT_HOST: u8 = 0x80;

#[derive(Default)]
struct State {
    adapter: Option<Box<dyn Privacy>>,
    covered: bool,
    /// 熄屏 is on, for this screen.
    dark: Option<Option<(u16, u16, u16)>>,
    image: Option<Vec<u8>>,
    image_rx: Option<(usize, Vec<u8>)>,
    ended: bool,
}

pub(crate) struct PrivacyCtl {
    state: Mutex<State>,
    tx: Mutex<Option<Sender<Req>>>,
    link: Weak<SessionLink>,
}

impl PrivacyCtl {
    pub fn new(adapter: Option<Box<dyn Privacy>>, link: &Arc<SessionLink>) -> Arc<Self> {
        Arc::new(PrivacyCtl {
            state: Mutex::new(State { adapter, ..Default::default() }),
            tx: Mutex::new(None),
            link: Arc::downgrade(link),
        })
    }

    pub fn is_dark(&self) -> bool {
        self.state.lock().unwrap().dark.is_some()
    }

    /// T_PRIVACY from the viewer.
    pub fn request(self: &Arc<Self>, mode: u8, screen: Option<(u16, u16, u16)>) {
        let mut tx = self.tx.lock().unwrap();
        if tx.is_none() {
            let (t, rx) = channel::<Req>();
            let weak = Arc::downgrade(self);
            let spawned = std::thread::Builder::new().name("host-privacy-ctl".into()).spawn(move || {
                while let Ok(mut req) = rx.recv() {
                    while let Ok(r) = rx.try_recv() {
                        req = r;
                    }
                    let Some(me) = weak.upgrade() else { break };
                    if let Some(state) = me.apply(req) {
                        if let Some(l) = me.link.upgrade() {
                            l.send(T_PRIVACY, &[state]);
                        }
                    }
                }
            });
            if let Err(e) = spawned {
                return log(format!("privacy screen: no thread: {e}"));
            }
            *tx = Some(t);
        }
        if let Some(t) = tx.as_ref() {
            let _ = t.send((mode, screen));
        }
    }

    /// The state to tell the viewer (None: the session has ended).
    fn apply(self: &Arc<Self>, (req, screen): Req) -> Option<u8> {
        let mut st = self.state.lock().unwrap();
        if st.ended {
            return None;
        }
        let st = &mut *st;
        let Some(p) = st.adapter.as_mut() else {
            return Some(if req == PRIVACY_MODE_OFF || req == OFF_AT_HOST { PRIVACY_OFF } else { PRIVACY_UNSUPPORTED });
        };
        // Another size: the real displays come back in between (there must always be one).
        let mut was_dark = false;
        if req != PRIVACY_MODE_DISPLAYS_OFF || st.dark.is_some_and(|d| d != screen) {
            if st.dark.take().is_some() {
                p.displays_on();
                was_dark = true;
            }
        }
        if req != PRIVACY_MODE_COVER && req != PRIVACY_MODE_DISPLAYS_OFF {
            let here = req == OFF_AT_HOST;
            if st.covered || was_dark {
                p.uncover();
                st.covered = false;
                log(if here { "privacy screen off (shortcut typed here)" } else { "privacy screen off" });
            }
            return Some(if here { PRIVACY_OFF_AT_HOST } else { PRIVACY_OFF });
        }
        if !st.covered {
            let weak = Arc::downgrade(self);
            let hotkey = Box::new(move || {
                if let Some(me) = weak.upgrade() {
                    me.request(OFF_AT_HOST, None);
                }
            });
            match p.cover(st.image.clone(), hotkey) {
                Ok(how) => {
                    log(format!("privacy screen on ({how})"));
                    st.covered = true;
                }
                Err(e) => {
                    log(format!("privacy screen unavailable: {e:#}"));
                    // No displays off without the cover (it holds the shortcut to undo it).
                    return Some(PRIVACY_UNSUPPORTED);
                }
            }
        }
        if req == PRIVACY_MODE_COVER || st.dark.is_some() {
            return Some(if st.dark.is_some() { PRIVACY_DISPLAYS_OFF } else { PRIVACY_ON });
        }
        match p.displays_off(screen) {
            Ok(()) => {
                st.dark = Some(screen);
                Some(PRIVACY_DISPLAYS_OFF)
            }
            Err(e) => {
                // The cover only (the viewer says it fell back).
                log(format!("displays off unavailable: {e:#}"));
                Some(PRIVACY_ON)
            }
        }
    }

    /// A T_PRIVACY_IMAGE chunk: u32 total, u32 offset, bytes (total 0: no picture).
    pub fn image_chunk(&self, r: &mut Reader) {
        let (Some(total), Some(offset)) = (r.u32(), r.u32()) else { return };
        let chunk = r.rest();
        let mut st = self.state.lock().unwrap();
        let done: Option<Option<Vec<u8>>> = if total == 0 {
            st.image_rx = None;
            Some(None)
        } else if total as u64 > PRIVACY_IMAGE_MAX || offset as usize + chunk.len() > total as usize {
            st.image_rx = None;
            None
        } else {
            if offset == 0 {
                st.image_rx = Some((total as usize, Vec::with_capacity((total as usize).min(4 << 20))));
            }
            match st.image_rx.as_mut() {
                Some((want, buf)) if *want == total as usize && buf.len() == offset as usize => {
                    buf.extend_from_slice(chunk);
                    if buf.len() < *want {
                        None
                    } else {
                        let img = st.image_rx.take().unwrap().1;
                        if picture_kind(&img).is_some() {
                            Some(Some(img))
                        } else {
                            log("privacy screen: the viewer sent a picture format this host can't show");
                            None
                        }
                    }
                }
                _ => {
                    st.image_rx = None;
                    None
                }
            }
        };
        if let Some(img) = done {
            st.image = img.clone();
            if st.covered {
                if let Some(p) = st.adapter.as_mut() {
                    p.set_image(img);
                }
            }
        }
    }

    /// The session ended: displays back on, cover down.
    pub fn end(&self) {
        let mut st = self.state.lock().unwrap();
        st.ended = true;
        let (dark, covered) = (st.dark.take().is_some(), std::mem::take(&mut st.covered));
        if let Some(p) = st.adapter.as_mut() {
            if dark {
                p.displays_on();
            }
            if covered || dark {
                p.uncover();
                log("privacy screen off (session ended)");
            }
        }
        st.adapter = None;
        *self.tx.lock().unwrap() = None;
    }
}

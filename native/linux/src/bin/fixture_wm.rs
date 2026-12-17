//! `monio-fixture-wm`: a minimal reparenting window manager for the LS-D tests (review 31 D4).
//! It claims SubstructureRedirect on the root, so it runs only on the private display of the harness.
//! If another WM holds the root, it exits 1 and manages nothing.
//!
//! Modes (one is required): `--plain` (ICCCM only: WM_STATE on managed windows) or `--ewmh` (also
//! `_NET_SUPPORTING_WM_CHECK` and `_NET_WM_NAME` on a check window, and `_NET_CLIENT_LIST` on the root).
//!
//! Behaviour:
//! - MapRequest: the frame is placed at the client's current root position, minus the border. The
//!   client is reparented into the frame at (BORDER, BORDER). Frame and client are mapped.
//!   A managed client that is mapped again gets its frame mapped again (review 31 D4).
//! - ConfigureRequest on a managed client: a size change resizes the client and the frame around
//!   the same frame position. A position change moves the frame. The client stays at (BORDER, BORDER).
//! - UnmapNotify: the frame is unmapped with the client. DestroyNotify: the frame is destroyed.
//! - PropertyNotify WM_NAME = "monio-unmanage" (test hook, MF-03 X7): the client is reparented to the
//!   root at its frame position, the frame is destroyed, and the client is released.
//! - The output `WM READY <mode>` is printed only after the root is claimed and the properties are
//!   set, and a round trip confirms they were accepted.
//!
//! Off Linux it prints the unsupported message and exits 2 (review 09 R-06).

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::session::{EXIT_REFUSED, require_private_session};
    use monio_native_linux::fixtures::xwin::{self, connect, sync};
    use monio_native_linux::fixtures::{Rect, frame_geometry};
    use std::io::Write;
    use std::process::ExitCode;
    use x11rb::COPY_FROM_PARENT;
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ConfigWindow, ConfigureWindowAux, ConnectionExt,
        CreateWindowAux, EventMask, PropMode, Window, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    const USAGE: &str = "usage: monio-fixture-wm --plain | --ewmh";
    const BORDER: u16 = 4;
    const UNMANAGE_HOOK: &[u8] = b"monio-unmanage";
    /// ICCCM WM_STATE values.
    const WITHDRAWN: u32 = 0;
    const NORMAL: u32 = 1;

    type Res<T> = Result<T, Box<dyn std::error::Error>>;

    struct Atoms {
        wm_state: u32,
        utf8: u32,
        net_check: u32,
        net_name: u32,
        net_client_list: u32,
    }

    fn intern(conn: &RustConnection, name: &[u8]) -> Res<u32> {
        Ok(conn.intern_atom(false, name)?.reply()?.atom)
    }

    struct Managed {
        client: Window,
        frame: Window,
        frame_rect: Rect,
        client_size: (u16, u16),
    }

    struct Wm {
        s: xwin::Session,
        ewmh: bool,
        atoms: Atoms,
        managed: Vec<Managed>,
        released: Vec<Window>,
    }

    impl Wm {
        fn conn(&self) -> &RustConnection {
            &self.s.conn
        }

        fn set_state(&self, client: Window, state: u32) -> Res<()> {
            self.conn().change_property32(
                PropMode::REPLACE,
                client,
                self.atoms.wm_state,
                self.atoms.wm_state,
                &[state, 0],
            )?;
            Ok(())
        }

        fn publish_client_list(&self) -> Res<()> {
            if !self.ewmh {
                return Ok(());
            }
            let list: Vec<u32> = self.managed.iter().map(|m| m.client).collect();
            self.conn().change_property32(
                PropMode::REPLACE,
                self.s.root,
                self.atoms.net_client_list,
                AtomEnum::WINDOW,
                &list,
            )?;
            Ok(())
        }

        fn index_of_client(&self, client: Window) -> Option<usize> {
            self.managed.iter().position(|m| m.client == client)
        }

        fn manage(&mut self, client: Window) -> Res<()> {
            let geo = self.conn().get_geometry(client)?.reply()?;
            let client_rect = Rect {
                x: geo.x,
                y: geo.y,
                width: geo.width,
                height: geo.height,
            };
            let frame_rect =
                frame_geometry(client_rect, BORDER).ok_or("frame geometry overflows")?;
            let frame = self.conn().generate_id()?;
            let aux = CreateWindowAux::new()
                .event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY);
            self.conn().create_window(
                COPY_FROM_PARENT as u8,
                frame,
                self.s.root,
                frame_rect.x,
                frame_rect.y,
                frame_rect.width,
                frame_rect.height,
                0,
                WindowClass::INPUT_OUTPUT,
                self.s.visual,
                &aux,
            )?;
            self.conn()
                .reparent_window(client, frame, BORDER as i16, BORDER as i16)?;
            xwin::watch_properties(&self.s, client)?;
            self.conn().map_window(frame)?;
            self.conn().map_window(client)?;
            self.set_state(client, NORMAL)?;
            self.managed.push(Managed {
                client,
                frame,
                frame_rect,
                client_size: (geo.width, geo.height),
            });
            self.publish_client_list()?;
            self.conn().flush()?;
            Ok(())
        }

        fn map_again(&self, index: usize) -> Res<()> {
            let m = &self.managed[index];
            self.conn().map_window(m.frame)?;
            self.conn().map_window(m.client)?;
            self.set_state(m.client, NORMAL)?;
            self.conn().flush()?;
            Ok(())
        }

        fn configure(
            &mut self,
            index: usize,
            mask: ConfigWindow,
            req_x: i16,
            req_y: i16,
            req_w: u16,
            req_h: u16,
        ) -> Res<()> {
            let (x, y, w, h) = {
                let m = &self.managed[index];
                (
                    if mask.contains(ConfigWindow::X) {
                        req_x
                    } else {
                        m.frame_rect.x
                    },
                    if mask.contains(ConfigWindow::Y) {
                        req_y
                    } else {
                        m.frame_rect.y
                    },
                    if mask.contains(ConfigWindow::WIDTH) {
                        req_w
                    } else {
                        m.client_size.0
                    },
                    if mask.contains(ConfigWindow::HEIGHT) {
                        req_h
                    } else {
                        m.client_size.1
                    },
                )
            };
            // (x, y) is the frame's root position, so the frame is the client size plus the border on
            // each side, and the border is not subtracted again (review 31 D4).
            let frame_rect = Rect {
                x,
                y,
                width: w.checked_add(2 * BORDER).ok_or("frame width overflows")?,
                height: h.checked_add(2 * BORDER).ok_or("frame height overflows")?,
            };
            let m = &mut self.managed[index];
            self.s.conn.configure_window(
                m.frame,
                &ConfigureWindowAux::new()
                    .x(i32::from(frame_rect.x))
                    .y(i32::from(frame_rect.y))
                    .width(u32::from(frame_rect.width))
                    .height(u32::from(frame_rect.height)),
            )?;
            self.s.conn.configure_window(
                m.client,
                &ConfigureWindowAux::new()
                    .x(i32::from(BORDER))
                    .y(i32::from(BORDER))
                    .width(u32::from(w))
                    .height(u32::from(h)),
            )?;
            m.frame_rect = frame_rect;
            m.client_size = (w, h);
            self.s.conn.flush()?;
            Ok(())
        }

        fn unmanage(&mut self, index: usize) -> Res<()> {
            let m = self.managed.remove(index);
            let x = m.frame_rect.x + BORDER as i16;
            let y = m.frame_rect.y + BORDER as i16;
            self.conn().reparent_window(m.client, self.s.root, x, y)?;
            self.conn().destroy_window(m.frame)?;
            self.conn().map_window(m.client)?;
            self.set_state(m.client, WITHDRAWN)?;
            self.released.push(m.client);
            self.publish_client_list()?;
            self.conn().flush()?;
            Ok(())
        }

        fn wm_name(&self, client: Window) -> Res<Vec<u8>> {
            let reply = self
                .conn()
                .get_property(false, client, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 256)?
                .reply()?;
            Ok(reply.value)
        }

        fn handle(&mut self, event: Event) -> Res<()> {
            match event {
                Event::MapRequest(e) => {
                    if self.released.contains(&e.window) {
                        self.conn().map_window(e.window)?;
                    } else if let Some(i) = self.index_of_client(e.window) {
                        self.map_again(i)?;
                    } else {
                        self.manage(e.window)?;
                    }
                    self.conn().flush()?;
                }
                Event::ConfigureRequest(e) => {
                    if let Some(i) = self.index_of_client(e.window) {
                        self.configure(i, e.value_mask, e.x, e.y, e.width, e.height)?;
                    } else {
                        let mut aux = ConfigureWindowAux::new();
                        if e.value_mask.contains(ConfigWindow::X) {
                            aux = aux.x(i32::from(e.x));
                        }
                        if e.value_mask.contains(ConfigWindow::Y) {
                            aux = aux.y(i32::from(e.y));
                        }
                        if e.value_mask.contains(ConfigWindow::WIDTH) {
                            aux = aux.width(u32::from(e.width));
                        }
                        if e.value_mask.contains(ConfigWindow::HEIGHT) {
                            aux = aux.height(u32::from(e.height));
                        }
                        self.conn().configure_window(e.window, &aux)?;
                    }
                    self.conn().flush()?;
                }
                Event::UnmapNotify(e) => {
                    if let Some(i) = self.index_of_client(e.window) {
                        self.conn().unmap_window(self.managed[i].frame)?;
                        self.set_state(e.window, WITHDRAWN)?;
                        self.conn().flush()?;
                    }
                }
                Event::DestroyNotify(e) => {
                    if let Some(i) = self.index_of_client(e.window) {
                        let m = self.managed.remove(i);
                        self.conn().destroy_window(m.frame)?;
                        self.publish_client_list()?;
                        self.conn().flush()?;
                    }
                    // A destroyed window gives its XID up; a new window with the same XID must be
                    // managed again, not mapped as released (review 33 E2).
                    self.released.retain(|w| *w != e.window);
                }
                Event::PropertyNotify(e) => {
                    let managed = self.index_of_client(e.window);
                    if let Some(i) = managed
                        && e.atom == u32::from(AtomEnum::WM_NAME)
                        && self.wm_name(e.window)? == UNMANAGE_HOOK
                    {
                        self.unmanage(i)?;
                    }
                }
                Event::Error(err) => return Err(format!("X error: {err:?}").into()),
                _ => {}
            }
            Ok(())
        }
    }

    fn start(s: xwin::Session, ewmh: bool) -> Res<Wm> {
        let aux = ChangeWindowAttributesAux::new()
            .event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY);
        s.conn.change_window_attributes(s.root, &aux)?.check()?;
        let atoms = Atoms {
            wm_state: intern(&s.conn, b"WM_STATE")?,
            utf8: intern(&s.conn, b"UTF8_STRING")?,
            net_check: intern(&s.conn, b"_NET_SUPPORTING_WM_CHECK")?,
            net_name: intern(&s.conn, b"_NET_WM_NAME")?,
            net_client_list: intern(&s.conn, b"_NET_CLIENT_LIST")?,
        };
        if ewmh {
            let check = s.conn.generate_id()?;
            s.conn.create_window(
                COPY_FROM_PARENT as u8,
                check,
                s.root,
                -1,
                -1,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )?;
            s.conn.change_property32(
                PropMode::REPLACE,
                s.root,
                atoms.net_check,
                AtomEnum::WINDOW,
                &[check],
            )?;
            s.conn.change_property32(
                PropMode::REPLACE,
                check,
                atoms.net_check,
                AtomEnum::WINDOW,
                &[check],
            )?;
            s.conn.change_property8(
                PropMode::REPLACE,
                check,
                atoms.net_name,
                atoms.utf8,
                b"monio-fixture-wm",
            )?;
            s.conn.change_property32(
                PropMode::REPLACE,
                s.root,
                atoms.net_client_list,
                AtomEnum::WINDOW,
                &[],
            )?;
        }
        if !ewmh {
            // A plain WM must not leave EWMH hints from an earlier EWMH WM on the root (they persist).
            s.conn.delete_property(s.root, atoms.net_client_list)?;
            s.conn.delete_property(s.root, atoms.net_check)?;
        }
        sync(&s)?;
        Ok(Wm {
            s,
            ewmh,
            atoms,
            managed: Vec::new(),
            released: Vec::new(),
        })
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let ewmh = match args.as_slice() {
        [a] if a == "--ewmh" => true,
        [a] if a == "--plain" => false,
        [] => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
        _ => {
            eprintln!("unknown arguments {args:?}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let session = match require_private_session() {
        Ok(s) => s,
        Err(reason) => {
            eprintln!("monio-fixture-wm: refused: {reason}");
            return ExitCode::from(EXIT_REFUSED);
        }
    };
    let s = match connect(&session.display) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("monio-fixture-wm: {e}");
            return ExitCode::from(1);
        }
    };
    let mut wm = match start(s, ewmh) {
        Ok(wm) => wm,
        Err(e) => {
            eprintln!("monio-fixture-wm: cannot start (another WM holds the root?): {e}");
            return ExitCode::from(1);
        }
    };
    println!("WM READY {}", if ewmh { "ewmh" } else { "plain" });
    let _ = std::io::stdout().flush();
    loop {
        let event = match wm.s.conn.wait_for_event() {
            Ok(event) => event,
            Err(e) => {
                eprintln!("monio-fixture-wm: {e}");
                return ExitCode::from(1);
            }
        };
        if let Err(e) = wm.handle(event) {
            eprintln!("monio-fixture-wm: {e}");
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("unsupported on this platform");
    std::process::ExitCode::from(2)
}

//! `monio-fixture-wm`: a minimal reparenting window manager for LS-D tests (review 09 LS-D). It
//! claims SubstructureRedirect on the root, so run it only on a private display created by the
//! harness. If another WM already holds the root, it exits 1 and manages nothing.
//!
//! Behaviour: MapRequest creates a frame at the client's geometry plus a border, reparents the client
//! into the frame, and maps both. ConfigureRequest is applied to the client, and the frame follows.
//! UnmapNotify and DestroyNotify on a managed client unmap or destroy its frame. `--ewmh` also
//! publishes `_NET_SUPPORTING_WM_CHECK` and `_NET_WM_NAME` on a check window. On Linux it always
//! prints `WM READY` once it holds the root. Off Linux it prints the unsupported message and exits 2
//! (review 09 R-06).

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::{Rect, frame_geometry, xwin};
    use std::process::ExitCode;
    use x11rb::COPY_FROM_PARENT;
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt, CreateWindowAux,
        EventMask, PropMode, Window, WindowClass,
    };
    use x11rb::wrapper::ConnectionExt as _;

    const BORDER: u16 = 4;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: monio-fixture-wm [--ewmh]");
        return ExitCode::SUCCESS;
    }
    let ewmh = args.iter().any(|a| a == "--ewmh");
    if let Some(other) = args.iter().find(|a| *a != "--ewmh") {
        eprintln!("unknown argument {other}\nusage: monio-fixture-wm [--ewmh]");
        return ExitCode::from(2);
    }

    let s = match xwin::connect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("monio-fixture-wm: {e}");
            return ExitCode::from(1);
        }
    };
    let root = s.root;
    let redirect = ChangeWindowAttributesAux::new()
        .event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY);
    let claimed = s
        .conn
        .change_window_attributes(root, &redirect)
        .map_err(|e| e.to_string())
        .and_then(|c| c.check().map_err(|e| e.to_string()));
    if let Err(e) = claimed {
        eprintln!("monio-fixture-wm: cannot claim the root (another WM?): {e}");
        return ExitCode::from(1);
    }

    if ewmh {
        let check = match s.conn.generate_id() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("monio-fixture-wm: {e}");
                return ExitCode::from(1);
            }
        };
        let _ = s.conn.create_window(
            COPY_FROM_PARENT as u8,
            check,
            root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            s.visual,
            &CreateWindowAux::new(),
        );
        let atom = |name: &[u8]| -> Result<u32, String> {
            let cookie = s.conn.intern_atom(false, name).map_err(|e| e.to_string())?;
            Ok(cookie.reply().map_err(|e| e.to_string())?.atom)
        };
        if let (Ok(net_check), Ok(net_name), Ok(utf8)) = (
            atom(b"_NET_SUPPORTING_WM_CHECK"),
            atom(b"_NET_WM_NAME"),
            atom(b"UTF8_STRING"),
        ) {
            let id = [check];
            let _ =
                s.conn
                    .change_property32(PropMode::REPLACE, root, net_check, AtomEnum::WINDOW, &id);
            let _ = s.conn.change_property32(
                PropMode::REPLACE,
                check,
                net_check,
                AtomEnum::WINDOW,
                &id,
            );
            let _ = s.conn.change_property8(
                PropMode::REPLACE,
                check,
                net_name,
                utf8,
                b"monio-fixture-wm",
            );
        }
        let _ = s.conn.flush();
    }

    // (client, frame) pairs for every managed window.
    let mut managed: Vec<(Window, Window)> = Vec::new();
    println!("WM READY");
    loop {
        let event = match s.conn.wait_for_event() {
            Ok(ev) => ev,
            Err(e) => {
                eprintln!("monio-fixture-wm: {e}");
                return ExitCode::from(1);
            }
        };
        let result: Result<(), Box<dyn std::error::Error>> = (|| {
            match event {
                Event::MapRequest(e) => {
                    if managed.iter().all(|(c, _)| *c != e.window) {
                        let geo = s.conn.get_geometry(e.window)?.reply()?;
                        let client = Rect {
                            x: geo.x,
                            y: geo.y,
                            width: geo.width,
                            height: geo.height,
                        };
                        let frame_rect =
                            frame_geometry(client, BORDER).ok_or("frame geometry overflows")?;
                        let frame = s.conn.generate_id()?;
                        let aux = CreateWindowAux::new().event_mask(
                            EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                        );
                        s.conn.create_window(
                            COPY_FROM_PARENT as u8,
                            frame,
                            root,
                            frame_rect.x,
                            frame_rect.y,
                            frame_rect.width,
                            frame_rect.height,
                            0,
                            WindowClass::INPUT_OUTPUT,
                            s.visual,
                            &aux,
                        )?;
                        s.conn
                            .reparent_window(e.window, frame, BORDER as i16, BORDER as i16)?;
                        managed.push((e.window, frame));
                        s.conn.map_window(frame)?;
                    }
                    s.conn.map_window(e.window)?;
                }
                Event::ConfigureRequest(e) => {
                    use x11rb::protocol::xproto::ConfigWindow;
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
                    s.conn.configure_window(e.window, &aux)?;
                    if let Some((_, frame)) = managed.iter().find(|(c, _)| *c == e.window) {
                        let geo = s.conn.get_geometry(e.window)?.reply()?;
                        let client = Rect {
                            x: geo.x,
                            y: geo.y,
                            width: geo.width,
                            height: geo.height,
                        };
                        let fr =
                            frame_geometry(client, BORDER).ok_or("frame geometry overflows")?;
                        s.conn.configure_window(
                            *frame,
                            &ConfigureWindowAux::new()
                                .x(i32::from(fr.x))
                                .y(i32::from(fr.y))
                                .width(u32::from(fr.width))
                                .height(u32::from(fr.height)),
                        )?;
                    }
                }
                Event::UnmapNotify(e) => {
                    if let Some((_, frame)) = managed.iter().find(|(c, _)| *c == e.window) {
                        s.conn.unmap_window(*frame)?;
                    }
                }
                Event::DestroyNotify(e) => {
                    if let Some(pos) = managed.iter().position(|(c, _)| *c == e.window) {
                        let (_, frame) = managed.remove(pos);
                        s.conn.destroy_window(frame)?;
                    }
                }
                _ => {}
            }
            s.conn.flush()?;
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("monio-fixture-wm: {e}");
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("unsupported on this platform");
    std::process::ExitCode::from(2)
}

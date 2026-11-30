//! Dev tool (Windows): time the UI Automation calls a web document can be
//! read with. `webtree <exact window title>` finds the window's documents
//! that hold text and, for each, times GetVisibleRanges, one cached fetch of
//! the whole element tree (two ways), and the line rects of one paragraph.
//! Prints numbers only, never text.
#[cfg(windows)]
fn main() {
    use slop_platform::windows::win;
    use std::time::Instant;
    use windows::core::{Interface, BOOL};
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};

    let want = std::env::args().nth(1).expect("title");
    struct Find {
        want: String,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp.0 as *mut Find);
        if IsWindowVisible(h).as_bool() && win::window_title(h) == f.want {
            f.found = Some(h);
            return false.into();
        }
        true.into()
    }
    let mut f = Find { want, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    let Some(hwnd) = f.found else {
        eprintln!("no window");
        std::process::exit(1);
    };
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let ua: IUIAutomation =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
        let root = ua.ElementFromHandle(hwnd).unwrap();
        let t = Instant::now();
        let cond = ua
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_DocumentControlTypeId.0),
            )
            .unwrap();
        let docs = root.FindAll(TreeScope_Descendants, &cond).unwrap();
        println!("find documents: {} in {:.1} ms", docs.Length().unwrap(), ms(t));
        for di in 0..docs.Length().unwrap() {
            let doc = docs.GetElement(di).unwrap();
            let Ok(p) = doc.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            else {
                continue;
            };
            let n = p
                .DocumentRange()
                .and_then(|r| r.GetText(200_000))
                .map(|s| s.to_string().trim().chars().count())
                .unwrap_or(0);
            let frame = win::to_rect(doc.CurrentBoundingRectangle().unwrap());
            println!("doc {di}: {n} chars, frame {frame:?}");
            if n < 100 {
                continue;
            }
            if std::env::var_os("DUMP").is_some() {
                // Structure only: control type, localized type, name length,
                // children, rect height; on-screen elements only.
                let cache = ua.CreateCacheRequest().unwrap();
                for id in [
                    UIA_ControlTypePropertyId,
                    UIA_NamePropertyId,
                    UIA_BoundingRectanglePropertyId,
                    UIA_LocalizedControlTypePropertyId,
                ] {
                    cache.AddProperty(id).unwrap();
                }
                cache.SetTreeScope(TreeScope_Subtree).unwrap();
                cache.SetTreeFilter(&ua.RawViewCondition().unwrap()).unwrap();
                let tree = doc.BuildUpdatedCache(&cache).unwrap();
                let mut stack = vec![(tree, 0usize)];
                let mut lines = 0;
                while let Some((e, d)) = stack.pop() {
                    let r = e.CachedBoundingRectangle().map(win::to_rect).unwrap_or_default();
                    if d > 0 && (r.is_empty() || !r.intersects(&frame)) {
                        continue;
                    }
                    let kids = e.GetCachedChildren().ok();
                    let nk = kids.as_ref().and_then(|k| k.Length().ok()).unwrap_or(0);
                    println!(
                        "{:indent$}{} {:?} name={} kids={nk} y={:.0} h={:.0}",
                        "",
                        e.CachedControlType().unwrap_or_default().0,
                        e.CachedLocalizedControlType().map(|s| s.to_string()).unwrap_or_default(),
                        e.CachedName().map(|s| s.len()).unwrap_or(0),
                        r.y,
                        r.h,
                        indent = d.min(40)
                    );
                    lines += 1;
                    if lines > 400 {
                        break;
                    }
                    if let Some(k) = kids {
                        for i in (0..nk).rev() {
                            if let Ok(c) = k.GetElement(i) {
                                stack.push((c, d + 1));
                            }
                        }
                    }
                }
                continue;
            }
            for round in 0..3 {
                println!("-- round {round}");
                // (a) visible ranges
                let t = Instant::now();
                let vr = p.GetVisibleRanges().unwrap();
                println!("(a) GetVisibleRanges: {} ranges in {:.1} ms", vr.Length().unwrap(), ms(t));

                // (b1) one cached subtree fetch, walked through CachedChildren
                let cache = ua.CreateCacheRequest().unwrap();
                for id in [
                    UIA_ControlTypePropertyId,
                    UIA_NamePropertyId,
                    UIA_BoundingRectanglePropertyId,
                    UIA_IsOffscreenPropertyId,
                ] {
                    cache.AddProperty(id).unwrap();
                }
                cache.SetTreeScope(TreeScope_Subtree).unwrap();
                cache.SetTreeFilter(&ua.RawViewCondition().unwrap()).unwrap();
                let t = Instant::now();
                let tree = doc.BuildUpdatedCache(&cache).unwrap();
                let fetch = ms(t);
                let t = Instant::now();
                let (mut nodes, mut texts, mut shown, mut chars) = (0, 0, 0, 0usize);
                let mut stack = vec![tree];
                while let Some(e) = stack.pop() {
                    nodes += 1;
                    if e.CachedControlType().unwrap_or_default() == UIA_TextControlTypeId {
                        texts += 1;
                        let off = e.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(true);
                        let r = e.CachedBoundingRectangle().map(win::to_rect).unwrap_or_default();
                        if !off && r.intersects(&frame) {
                            shown += 1;
                            chars += e.CachedName().map(|s| s.len()).unwrap_or(0);
                        }
                    }
                    if let Ok(kids) = e.GetCachedChildren() {
                        for i in 0..kids.Length().unwrap_or(0) {
                            if let Ok(k) = kids.GetElement(i) {
                                stack.push(k);
                            }
                        }
                    }
                }
                println!(
                    "(b1) BuildUpdatedCache subtree (raw): {fetch:.1} ms; walk cached {:.1} ms; nodes={nodes} text={texts} shown={shown} chars={chars}",
                    ms(t)
                );
                // (b2) FindAllBuildCache descendants, text elements only
                let c2 = ua.CreateCacheRequest().unwrap();
                for id in [
                    UIA_ControlTypePropertyId,
                    UIA_NamePropertyId,
                    UIA_BoundingRectanglePropertyId,
                    UIA_IsOffscreenPropertyId,
                ] {
                    c2.AddProperty(id).unwrap();
                }
                let tc = ua
                    .CreatePropertyCondition(
                        UIA_ControlTypePropertyId,
                        &VARIANT::from(UIA_TextControlTypeId.0),
                    )
                    .unwrap();
                let on = ua
                    .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
                    .unwrap();
                let both = ua.CreateAndCondition(&tc, &on).unwrap();
                let t = Instant::now();
                let found = doc.FindAllBuildCache(TreeScope_Descendants, &both, &c2).unwrap();
                println!(
                    "(b2) FindAllBuildCache(text & onscreen): {} in {:.1} ms",
                    found.Length().unwrap(),
                    ms(t)
                );
                // (b3) control view subtree
                cache.SetTreeFilter(&ua.ControlViewCondition().unwrap()).unwrap();
                let t = Instant::now();
                let _ = doc.BuildUpdatedCache(&cache).unwrap();
                println!("(b3) BuildUpdatedCache subtree (control view): {:.1} ms", ms(t));
                // (b4) parents: ancestor chain of one element via a cached walker
                // (c) line rects of the paragraph-ish element in the middle
                let n = found.Length().unwrap();
                if n > 0 {
                    let el = found.GetElement(n / 2).unwrap();
                    let t = Instant::now();
                    let r = p.RangeFromChild(&el).unwrap();
                    let a = ms(t);
                    let t = Instant::now();
                    let sa = r.GetBoundingRectangles().unwrap();
                    let nr = if sa.is_null() {
                        0
                    } else {
                        let hi = windows::Win32::System::Ole::SafeArrayGetUBound(sa, 1).unwrap_or(-1);
                        let _ = windows::Win32::System::Ole::SafeArrayDestroy(sa);
                        (hi + 1) / 4
                    };
                    println!(
                        "(c) RangeFromChild {a:.1} ms, GetBoundingRectangles {:.1} ms ({nr} rects)",
                        ms(t)
                    );
                    let t = Instant::now();
                    let mut total = 0;
                    for i in 0..n {
                        let el = found.GetElement(i).unwrap();
                        if let Ok(r) = p.RangeFromChild(&el) {
                            if let Ok(sa) = r.GetBoundingRectangles() {
                                if !sa.is_null() {
                                    total += 1;
                                    let _ = windows::Win32::System::Ole::SafeArrayDestroy(sa);
                                }
                            }
                        }
                    }
                    println!("(c2) rects for all {n} on-screen text elements: {:.1} ms ({total} ok)", ms(t));
                    let _ = el.cast::<IUIAutomationElement>();
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn main() {}

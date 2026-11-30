//! Dev tool: `axfind <pid> <prefix>` prints each static text whose value
//! starts with <prefix>, with its ancestors' role and frame.
#[cfg(target_os = "macos")]
fn main() {
    use slop_platform::macos::ax::{self, attr, Element};
    let mut a = std::env::args().skip(1);
    let pid: i32 = a.next().unwrap().parse().unwrap();
    let prefix = a.next().unwrap();
    let app = Element::application(pid);
    let win = app.element_attr(attr::FOCUSED_WINDOW).or_else(|| app.element_attr("AXMainWindow")).expect("window");
    let mut stack = vec![(win, 0usize)];
    let mut n = 0;
    while let Some((el, d)) = stack.pop() {
        n += 1;
        if n > 20000 || d > 60 { continue; }
        let role = el.string_attr(attr::ROLE).unwrap_or_default();
        if role == "AXStaticText" {
            if el.string_attr(attr::VALUE).is_some_and(|v| v.starts_with(&prefix)) {
                let mut cur = Some(el.clone());
                let mut i = 0;
                while let Some(e) = cur {
                    if i > 8 { break; }
                    let f = e.frame();
                    let cls = e.attr("AXDOMClassList").map(|v| format!("{:?}", v)).unwrap_or_default();
                    println!("  {i} {} {:?} {:?} {}", e.string_attr(attr::ROLE).unwrap_or_default(), e.string_attr(attr::SUBROLE), f.map(|f| (f.x, f.y, f.w, f.h)), cls.chars().take(200).collect::<String>());
                    cur = e.element_attr("AXParent");
                    i += 1;
                }
                println!("--");
            }
            continue;
        }
        if let Some(c) = el.attr(attr::CHILDREN) {
            for c in ax::as_elements(c).into_iter().rev() { stack.push((c, d + 1)); }
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn main() {}

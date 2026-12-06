//! The view: a function of [`State`] and nothing else.

mod chat;
mod link;
mod parts;
mod sidebar;
pub mod theme;

use std::rc::Rc;

use rune::{Cx, El, Spring, SystemMaterial};
use rune_kit::ControlSize;
use rune_kit::shell::{PaneMotion, SidebarToggle, SplitView};

use crate::model::{Link, State};
use theme::Theme;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = Rc::new(Theme::new(cx.system_dark()));
    let mut layer = Vec::new();
    let body = match s.link {
        Link::Linked => shell(s, cx, &t, &mut layer),
        _ => link::screen(s, cx, &t),
    };
    rune_kit::root(body, layer)
        .on_window_focus(|s: &mut State, focused: bool, _: &mut rune::Tx| s.set_focused(focused))
        .on_paste_content(|s: &mut State, content, _: &mut rune::Tx| {
            s.paste(content);
        })
}

fn shell(s: &State, cx: &mut Cx<State>, t: &Rc<Theme>, layer: &mut Vec<El>) -> El {
    let k = &t.k;
    let view = SplitView::new(chat::conversation(s, t))
        .sidebar(
            &s.sidebar,
            |s: &mut State| &mut s.sidebar,
            sidebar::sidebar(s, t, layer),
        )
        .toolbar(chat::header(s, t))
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(8.0)
        .toolbar_in_panel()
        .sidebar_padding(10.0, 6.0)
        .sidebar_toggle(
            SidebarToggle::new()
                .size(ControlSize::Large)
                .past_lights(16.0)
                .edge(14.0)
                .gap(4.0)
                .in_header()
                .unread(s.unread_total() > 0),
        )
        .pane_motion(
            PaneMotion::new()
                .spring(Spring::new(0.3, 0.0))
                .scale_with_width(480.0, 0.15, 0.3)
                .fade_tail(0.15),
        )
        .reduced_motion(cx.is_reduced_motion())
        .build(k);
    if cx.system_reduced_transparency() {
        view
    } else {
        view.system_material(SystemMaterial::Sidebar)
    }
}

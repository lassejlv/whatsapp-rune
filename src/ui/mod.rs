//! The view: a function of [`State`] and nothing else.

mod call;
mod chat;
mod ephemeral;
mod format;
mod groups;
mod link;
mod links;
mod mentions;
mod parts;
mod picker;
mod poll;
mod profile;
mod record;
mod settings;
mod sidebar;
mod status;
pub mod theme;

use std::rc::Rc;

use rune::{Cx, El, Spring, SystemMaterial};
use rune_kit::ControlSize;
use rune_kit::shell::{PaneMotion, SidebarToggle, SplitView};

use crate::model::{Link, State};
use theme::Theme;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = Rc::new(Theme::new(s.settings.appearance.dark(cx.system_dark())));
    // Window buttons the app's title bar carries (Windows, GNOME) take the theme's ink.
    cx.caption_color(t.text);
    let mut layer = Vec::new();
    let body = match s.link {
        Link::Linked if s.settings_open => settings::page(s, &t, cx),
        Link::Linked if s.stories.open => status::page(s, &t, cx, &mut layer),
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
    groups::dialogs(s, t, layer);
    mentions::suggestions(s, t, layer);
    let (leading, trailing) = (cx.titlebar_inset(), cx.chrome_insets().trailing);
    ephemeral::viewer(s, t, leading, trailing, layer);
    let view = SplitView::new(chat::conversation(s, t))
        .sidebar(
            &s.sidebar,
            |s: &mut State| &mut s.sidebar,
            sidebar::sidebar(s, t, layer),
        )
        .inspector(
            &s.profile,
            |s: &mut State| &mut s.profile,
            profile::panel(s, t, cx.chrome_insets().trailing > 0.0),
        )
        .toolbar(chat::header(s, t, cx.chrome_insets().trailing))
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

//! The sticker and GIF picker above the composer: two quiet tabs, the favourites, then what
//! was sent and received lately. Pressing one sends it; a secondary press makes it a favourite.

use rune::{Color, El, PointerPress, PopupItem, PopupMenu, SurfaceFit, Tx, col, row, text};

use super::theme::Theme;
use crate::files;
use crate::model::{Kind, Media, Picker, State};
use crate::stickers::favorite_key;

const STICKER: f32 = 72.0;
const GIF: (f32, f32) = (128.0, 96.0);

pub fn picker(s: &State, t: &Theme, tab: Picker) -> El {
    let kind = match tab {
        Picker::Stickers => Kind::Sticker,
        Picker::Gifs => Kind::Video,
    };
    let tabs = row()
        .key("picker-tabs")
        .role("tablist")
        .label("Stickers and GIFs")
        .gap(2.0)
        .px(8.0)
        .pt(8.0)
        .child(tab_button(s, t, Picker::Stickers, "Stickers"))
        .child(tab_button(s, t, Picker::Gifs, "GIFs"));

    let mut body = col()
        .key("picker-body")
        .role("tabpanel")
        .w_full()
        .gap(14.0)
        .px(12.0)
        .pt(6.0)
        .pb(12.0);
    let favorites: Vec<El> = s
        .favorites_of(kind)
        .map(|f| tile(s, t, None, f.media.identity(), kind, &f.media))
        .collect();
    if !favorites.is_empty() {
        body = body.child(section(t, "favorites", "Favourites", favorites));
    }
    let recent: Vec<El> = s
        .recent(kind)
        .into_iter()
        .filter_map(|(chat, m)| {
            let media = m.media.as_ref()?;
            Some(tile(s, t, Some(chat), &m.id, kind, media))
        })
        .collect();
    if recent.is_empty() {
        let words = match tab {
            Picker::Stickers => "Stickers you send or receive show up here",
            Picker::Gifs => "GIFs you send or receive show up here",
        };
        body = body.child(
            text(words)
                .key("picker-empty")
                .font(t.font(13.0, 400.0))
                .color(t.text_3)
                .pt(8.0)
                .px(2.0),
        );
    } else {
        body = body.child(section(t, "recent", "Recent", recent));
    }

    col()
        .key("picker")
        .w_full()
        .h(300.0)
        .mb(8.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.edge)
        .box_shadow(t.card_shadow())
        .clip_rounded(16.0)
        .child(tabs)
        .child(
            col()
                .key("picker-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .child(body),
        )
}

/// A tab: the open one in the text colour on a quiet step, the other muted.
fn tab_button(s: &State, t: &Theme, tab: Picker, label: &str) -> El {
    let on = s.picker == Some(tab);
    let mut b = row()
        .key(match tab {
            Picker::Stickers => "tab-stickers",
            Picker::Gifs => "tab-gifs",
        })
        .role("tab")
        .label(label.to_owned())
        .checked(on)
        .h(28.0)
        .px(10.0)
        .radius(8.0)
        .center()
        .focusable(true)
        .child(
            text(label.to_owned())
                .font(t.font(13.0, 500.0))
                .color(if on { t.text } else { t.text_3 }),
        );
    if on {
        b = b.fill(t.hover);
    }
    t.k.interactive(b)
        .on_press(move |s: &mut State| s.picker = Some(tab))
}

fn section(t: &Theme, key: &str, title: &str, tiles: Vec<El>) -> El {
    let mut grid = row()
        .key("grid")
        .role("list")
        .label(title.to_owned())
        .w_full()
        .gap(6.0)
        .flex_wrap();
    for tile in tiles {
        grid = grid.child(tile);
    }
    col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .child(
            text(title.to_owned())
                .font(t.font(12.0, 500.0))
                .color(t.text_2)
                .px(2.0)
                .a11y_hidden(),
        )
        .child(grid)
}

/// One sticker or GIF. `chat` and `id` name the message it came from, or (without a chat) the
/// favourite's identity.
fn tile(s: &State, t: &Theme, chat: Option<&str>, id: &str, kind: Kind, media: &Media) -> El {
    let picture_key = match chat {
        Some(_) => id.to_owned(),
        None => favorite_key(id),
    };
    let (thumb, full) = s.pictures.media_of(&picture_key);
    let gif = kind == Kind::Video;
    let (w, h) = if gif { GIF } else { (STICKER, STICKER) };
    let fit = if gif {
        SurfaceFit::Fill
    } else {
        SurfaceFit::Fit
    };
    let favorite = s.is_favorite(media);
    let what = if gif { "GIF" } else { "Sticker" };
    let mut picture = row()
        .size(w, h)
        .radius(10.0)
        .clip_rounded(10.0)
        .a11y_hidden();
    if gif || (thumb.is_none() && full.is_none()) {
        picture = picture.fill(t.text.alpha(0.06));
    }
    if let Some(pixels) = full.or(thumb) {
        let inset = if gif { 0.0 } else { 6.0 };
        picture = picture.child(
            row()
                .pin(Some(inset), Some(inset), Some(inset), Some(inset))
                .pixels_fit(pixels, fit),
        );
    }
    if gif {
        picture = picture.child(
            row()
                .pin(Some(6.0), None, None, Some(6.0))
                .h(18.0)
                .px(6.0)
                .radius(9.0)
                .center()
                .fill(Color::BLACK.alpha(0.5))
                .child(
                    text("GIF")
                        .font(t.font(10.0, 500.0))
                        .color(Color::WHITE.alpha(0.92)),
                ),
        );
    }
    let key = match chat {
        Some(_) => format!("pick-{id}"),
        None => format!("fav-{}", files::safe(id)),
    };
    let (send, menu, shown) = (
        media.clone(),
        media.clone(),
        (chat.map(str::to_owned), id.to_owned()),
    );
    t.k.interactive(
        row()
            .key(key)
            .role("listitem")
            .label(if favorite {
                format!("Send {}, favourite", what.to_lowercase())
            } else {
                format!("Send {}", what.to_lowercase())
            })
            .radius(10.0)
            .focusable(true)
            .child(picture),
    )
    .on_press_tx(move |s: &mut State, tx: &mut Tx| {
        s.send_pick(kind, &send);
        tx.scroll_to_bottom("messages");
    })
    .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| {
        favorite_menu(s, kind, &menu, at, tx)
    })
    .on_mount(move |s: &mut State, _: &mut Tx| s.pick_shown(shown.0.as_deref(), &shown.1))
}

/// A secondary press on a sticker or GIF: send it, or make it a favourite or no longer one.
fn favorite_menu(s: &mut State, kind: Kind, media: &Media, at: PointerPress, tx: &mut Tx) {
    let favorite = s.is_favorite(media);
    let items = PopupMenu::new()
        .item(PopupItem::new("send", "Send"))
        .separator()
        .item(if favorite {
            PopupItem::new("unfavorite", "Remove from favourites")
        } else {
            PopupItem::new("favorite", "Add to favourites")
        });
    let media = media.clone();
    tx.popup_menu(
        items,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("send") => {
                s.send_pick(kind, &media);
                tx.scroll_to_bottom("messages");
            }
            Some("favorite") => s.set_favorite(kind, &media, true),
            Some("unfavorite") => s.set_favorite(kind, &media, false),
            _ => {}
        },
    );
}

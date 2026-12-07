//! Link previews as the view draws them: a quiet card in a message, above its words, and a
//! strip above the composer's field for the draft's link, which can be taken away.

use rune::{Cursor, El, SurfaceFit, Tx, col, icon, row, text};

use super::parts;
use super::theme::Theme;
use crate::links::{Preview, Shown, draft_picture_key, picture_key, site};
use crate::model::{Detail, Kind, Message, State};

/// The side of a preview's picture in a message, and in the strip.
const PICTURE: f32 = 56.0;
const STRIP_PICTURE: f32 = 40.0;

/// A message's link preview: its picture at the left, the page's title at weight 500 and its
/// site in one muted line. Pressing it opens the page. Only a text whose words still hold the
/// link has one: an edit that took the link out takes the card with it.
pub fn card(s: &State, chat: &str, m: &Message, t: &Theme) -> Option<El> {
    let Some(Detail::Link(preview)) = m.detail.as_deref() else {
        return None;
    };
    if m.kind != Kind::Text || !m.text.contains(preview.matched.as_str()) {
        return None;
    }
    let (address, place) = (preview.address(), preview.site());
    let title = headline(preview, &place);
    let mut card = row()
        .key("link-card")
        .role("link")
        .label(format!("{title}, {place}"))
        .min_w(220.0)
        .max_w(380.0)
        .gap(10.0)
        .pl(6.0)
        .py(6.0)
        .pr(12.0)
        .radius(10.0)
        .center_y()
        .focusable(true)
        .cursor(Cursor::Pointer)
        .fill(t.text.alpha(0.05));
    if preview.thumb.is_some() {
        let pixels = s.pictures.media_of(&picture_key(&m.id)).0;
        let (chat, id) = (chat.to_owned(), m.id.clone());
        card = card
            .child(picture(t, pixels, PICTURE, 7.0))
            .on_mount(move |s: &mut State, _: &mut Tx| s.link_shown(&chat, &id));
    }
    let card = card
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .a11y_hidden()
                .child(
                    text(title)
                        .font(t.font(13.0, 500.0).lh(18.0))
                        .color(t.text)
                        .max_lines(2),
                )
                .child(
                    text(place)
                        .font(t.font(12.0, 400.0))
                        .color(t.text_3)
                        .max_lines(1),
                ),
        )
        .on_press_tx(move |_: &mut State, tx: &mut Tx| {
            let _ = tx.open_url(&address);
        });
    Some(t.k.interactive(card))
}

/// The strip above the composer's field while the draft has a link: the page's picture (a
/// link glyph until there is one), its title and its site, or "Fetching preview" while the
/// page is on its way. The caller adds the button that takes it away. None while there is
/// nothing to show.
pub fn composing(s: &State, t: &Theme) -> Option<El> {
    let (found, shown) = s.draft_preview()?;
    let place = site(&found.url);
    let (title, line, pixels) = match shown {
        Shown::Loading => (place.clone(), "Fetching preview".to_owned(), None),
        Shown::Ready(preview) => (
            headline(preview, &place),
            place.clone(),
            s.pictures.media_of(&draft_picture_key(&found.url)).0,
        ),
        Shown::Failed => return None,
    };
    let tile = match pixels {
        Some(_) => picture(t, pixels, STRIP_PICTURE, 8.0),
        None => row()
            .size(STRIP_PICTURE, STRIP_PICTURE)
            .radius(8.0)
            .center()
            .fill(t.text.alpha(0.06))
            .child(icon(&parts::LINK, 18.0).color(t.text_2)),
    };
    Some(
        row()
            .key("link-preview")
            .role("group")
            .label(format!("Link preview: {title}"))
            .w_full()
            .gap(10.0)
            .pl(4.0)
            .pr(2.0)
            .py(4.0)
            .center_y()
            .child(tile.a11y_hidden())
            .child(
                col()
                    .gap(1.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .shrink()
                    .a11y_hidden()
                    .child(
                        text(title)
                            .font(t.font(13.0, 500.0))
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(line)
                            .font(t.font(12.0, 400.0))
                            .color(t.text_3)
                            .truncate(),
                    ),
            ),
    )
}

/// The page's title, or its description when it has none, or else its site.
fn headline(preview: &Preview, place: &str) -> String {
    [&preview.title, &preview.description]
        .into_iter()
        .find(|w| !w.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| place.to_owned())
}

/// A preview's picture, cropped to a square on a quiet tile.
fn picture(t: &Theme, pixels: Option<&rune::Pixels>, side: f32, radius: f32) -> El {
    let mut tile = row()
        .size(side, side)
        .radius(radius)
        .fill(t.text.alpha(0.06));
    if let Some(pixels) = pixels {
        tile = tile.child(
            row()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(radius)
                .pixels_fit(pixels, SurfaceFit::Fill),
        );
    }
    tile
}

//! The two layouts a mail can open in, as small pictures of the window: for the setup's last page.

use rune::{El, el};
use rune_kit::Kit;

use crate::theme;

pub fn split_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.56).round();
    let band = vec![
        el().absolute(w / 2.0 - 18.0, 5.0).w(36.0).h(8.0).radius(4.0).fill(i.well),
        el().absolute(w / 2.0 - 17.0, 6.0).w(12.0).h(6.0).radius(3.0).fill(i.raised),
        el().absolute(w - 34.0, 5.0).w(28.0).h(8.0).radius(4.0).fill(i.well),
    ];
    let inner_w = w - 10.0;
    let pane_h = h - 22.0;
    let list_w = (inner_w * 0.37).round();
    let gap = 3.0;
    let reader_x = 5.0 + list_w + gap;
    let reader_w = (inner_w - list_w - gap).max(20.0);

    let list_pane = el().absolute(5.0, 17.0).w(list_w).h(pane_h).radius(5.0).fill(i.page).border(1.0, i.tray_edge);
    let reader_pane = el().absolute(reader_x, 17.0).w(reader_w).h(pane_h).radius(5.0).fill(i.page).border(1.0, i.tray_edge);

    let mut list_rows = Vec::new();
    for n in 0..5 {
        let y = 23.0 + n as f32 * 11.5;
        if n == 1 {
            list_rows.push(el().absolute(8.0, y - 2.0).w(list_w - 6.0).h(10.0).radius(3.0).fill(i.chosen));
            list_rows.push(el().absolute(8.0, y - 1.0).w(1.5).h(8.0).radius(1.0).fill(i.accent));
        }
        list_rows.push(mini_line(k, 12.0, y, (list_w - 18.0) * if n % 2 == 0 { 0.56 } else { 0.68 }, n == 1));
        list_rows.push(mini_line(k, 12.0, y + 4.0, (list_w - 18.0) * 0.88, false));
    }

    let rx = reader_x + 8.0;
    let rw = (reader_w - 16.0).max(16.0);
    let reader_content = vec![
        el().absolute(rx, 24.0).size(8.0, 8.0).radius(4.0).fill(i.well).border(1.0, i.edge),
        mini_line(k, rx + 11.0, 24.5, rw * 0.55, true),
        mini_line(k, rx + 11.0, 29.0, rw * 0.34, false),
        el().absolute(rx, 37.0).w(rw).h(1.0).fill(i.rule),
        mini_line(k, rx, 42.5, rw * 0.92, false),
        mini_line(k, rx, 48.0, rw * 0.84, false),
        mini_line(k, rx, 53.5, rw * 0.9, false),
        mini_line(k, rx, 59.0, rw * 0.62, false),
        mini_line(k, rx, 67.0, rw * 0.86, false),
        mini_line(k, rx, 72.5, rw * 0.54, false),
    ];

    mini_window(k, w)
        .children(mini_lights(k))
        .children(band)
        .child(list_pane)
        .child(reader_pane)
        .children(list_rows)
        .children(reader_content)
}

pub fn zen_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.56).round();
    let band = vec![
        el().absolute(w / 2.0 - 18.0, 5.0).w(36.0).h(8.0).radius(4.0).fill(i.well),
        el().absolute(w / 2.0 - 17.0, 6.0).w(12.0).h(6.0).radius(3.0).fill(i.raised),
        el().absolute(w - 34.0, 5.0).w(28.0).h(8.0).radius(4.0).fill(i.well),
    ];
    let tray = el().absolute(5.0, 17.0).w(w - 10.0).h(h - 22.0).radius(5.0).fill(i.page).border(1.0, i.tray_edge);

    // Centered single-column Zen reading view (full-width canvas, no list beside it).
    let col_w = ((w - 10.0) * 0.58).round();
    let cx = ((w - col_w) / 2.0).round();
    let content = vec![
        mini_line(k, cx, 24.5, col_w * 0.62, true),
        el().absolute(cx, 31.5).size(7.0, 7.0).radius(3.5).fill(i.well).border(1.0, i.edge),
        mini_line(k, cx + 10.0, 33.5, col_w * 0.36, false),
        el().absolute(cx, 42.0).w(col_w).h(1.0).fill(i.rule),
        mini_line(k, cx, 47.5, col_w * 0.96, false),
        mini_line(k, cx, 53.0, col_w * 0.9, false),
        mini_line(k, cx, 58.5, col_w * 0.94, false),
        mini_line(k, cx, 64.0, col_w * 0.68, false),
        mini_line(k, cx, 72.0, col_w * 0.88, false),
    ];

    mini_window(k, w)
        .children(mini_lights(k))
        .children(band)
        .child(tray)
        .children(content)
}

fn mini_window(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    el()
        .w(w)
        .h((w * 0.56).round())
        .radius(7.0)
        .fill(i.canvas)
        .border(1.0, i.edge)
        .clip_rounded(7.0)
        .a11y_hidden()
}

fn mini_line(k: &Kit, x: f32, y: f32, w: f32, strong: bool) -> El {
    let i = theme::ink(k.dark);
    el().absolute(x, y).w(w).h(3.0).radius(1.5).fill(if strong { i.muted } else { i.rule })
}

fn mini_lights(k: &Kit) -> Vec<El> {
    let _ = k;
    ["#FF5F57", "#FEBC2E", "#28C840"]
        .into_iter()
        .filter_map(rune::color::hex)
        .enumerate()
        .map(|(n, c)| el().absolute(6.0 + n as f32 * 6.0, 6.0).size(4.0, 4.0).radius(2.0).fill(c))
        .collect()
}

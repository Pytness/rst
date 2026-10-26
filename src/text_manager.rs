use crate::colors::Color;
use crate::font_registry::FontStyle;
use crate::glyph::UnderlineStyle;
use crate::win::TermWindow;

#[derive(Clone, Copy)]
pub struct TermGlyph {
    pub char: char,
    pub fg_color: Color,
    pub bg_color: Color,
    pub font_style: FontStyle,
    pub underline: Option<(UnderlineStyle, Color)>,
    pub struck: bool,
}

pub struct CellPosition {
    pub x: u32,
    pub y: u32,
}

pub struct CellBox {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

pub struct TextManager {
    pub font_width: u32,
    pub font_height: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub border_x_px: u32,
    pub border_y_px: u32,
}

impl TextManager {
    pub fn new(
        font_width: u32,
        font_height: u32,
        window_width: u32,
        window_height: u32,
        min_border_px: u32,
    ) -> Self {
        let cols = window_width.saturating_sub(2 * min_border_px) / font_width.max(1);
        let rows = window_height.saturating_sub(2 * min_border_px) / font_height.max(1);

        let border_y_px = (window_height - (rows * font_height)) / 2;
        let border_x_px = (window_width - (cols * font_width)) / 2;
        Self {
            font_width,
            font_height,
            window_width,
            window_height,
            border_x_px,
            border_y_px,
        }
    }

    pub fn set_window_size(&mut self, win: &TermWindow) {
        self.border_x_px = win.hborderpx;
        self.border_y_px = win.vborderpx;
        self.window_width = win.w;
        self.window_height = win.h;
    }

    pub fn get_cell_position(&self, row: usize, col: usize) -> CellPosition {
        let x = col as u32 * self.font_width + self.border_x_px;
        // Add font_height to y to account for rendering starting from the baseline,
        // so we want to position the text such that it fits within the cell.
        let y = row as u32 * self.font_height + self.font_height + self.border_y_px;

        CellPosition { x, y }
    }

    pub fn get_cell_box(&self, row: usize, col: usize) -> CellBox {
        let CellPosition { x, y } = self.get_cell_position(row, col);

        CellBox {
            x,
            y,
            width: self.font_width,
            height: self.font_height,
        }
    }
}

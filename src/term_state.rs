use bitflags::bitflags;

use crate::boxdraw::boxdraw::isboxdraw;
use crate::config;
use crate::glyph::{Glyph, GlyphAttribute};
use crate::kitty::{tdefcolor, tsetdecorcolor, tsetdecorstyle};
use crate::terminal::Term;
use crate::utils::{is_control, utf8decode};
use crate::win::WinMode;

pub static mut IOFD: i32 = 1;
// -1 until `Term::ttynew` forks the shell and assigns the real pty fd; guards
// against writing to fd 0 (this process's own stdin) if something tries to
// notify the pty (e.g. a focus event) before the shell exists.
pub static mut CMDFD: i32 = -1;
pub static mut PID: i32 = 0;
pub static mut SU: usize = 0;
pub static mut SUTV: Option<std::time::Instant> = None;
pub static mut TWRITE_ABORTED: bool = false;

/// Whether a synchronized update is in progress, ending it once it has lasted
/// `timeout` ms so a client that never sends ESU can't freeze the screen.
pub fn tinsync(timeout: u64) -> bool {
    unsafe {
        if SU != 0 && SUTV.is_some_and(|tv| tv.elapsed().as_millis() as u64 >= timeout) {
            SU = 0;
        }

        SU != 0
    }
}

/// fd for the raw-bytes-read-from-the-pty log (child's output), or -1 if disabled.
static mut LOG_READ_FD: i32 = -1;
/// fd for the raw-bytes-written-to-the-pty log (our input to the child), or -1 if disabled.
static mut LOG_WRITE_FD: i32 = -1;

pub static mut LOG_ENABLED: bool = false;

/// Opens `rst-read.log` and `rst-write.log` (truncated) in the current
/// directory to capture the raw tty byte streams. Best-effort: a failure to
/// open either file just leaves that log disabled, it doesn't stop the
/// terminal from starting.
pub fn init_tty_logs() {
    unsafe fn open_log(path: &std::ffi::CStr) -> i32 {
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o644,
            )
        };

        if fd < 0 {
            eprintln!(
                "Error opening {}: {}",
                path.to_string_lossy(),
                std::io::Error::last_os_error()
            );
        }

        fd
    }

    unsafe {
        *(&raw mut LOG_READ_FD) = open_log(c"rst-read.log");
        *(&raw mut LOG_WRITE_FD) = open_log(c"rst-write.log");
    }
}

/// Appends `buf` verbatim to `*fd_ptr` (no framing, timestamps, or separators).
/// On write failure the log is closed and disabled for the rest of the run.
unsafe fn log_bytes(fd_ptr: *mut i32, buf: &[u8]) {
    unsafe {
        if !LOG_ENABLED {
            return;
        }

        let fd = *fd_ptr;
        if fd < 0 || buf.is_empty() {
            return;
        }

        let ptr = buf.as_ptr() as *const libc::c_void;
        let mut written = 0usize;

        while written < buf.len() {
            let r = libc::write(fd, ptr.add(written), buf.len() - written);

            if r <= 0 {
                eprintln!("Error writing tty log, disabling it for the rest of the run");
                libc::close(fd);
                *fd_ptr = -1;
                return;
            }

            written += r as usize;
        }
    }
}

/// Logs bytes actually read from the pty (the child's output).
pub fn log_tty_read(buf: &[u8]) {
    unsafe { log_bytes(&raw mut LOG_READ_FD, buf) };
}

/// Logs bytes actually written to the pty (our input to the child).
pub fn log_tty_write(buf: &[u8]) {
    unsafe { log_bytes(&raw mut LOG_WRITE_FD, buf) };
}

pub const DECOR_DEFAULT_COLOR: u32 = 0x0FFFFFF;
pub const IMAGE_PLACEHOLDER_CHAR: char = '\u{10EEEE}';
pub const IMAGE_PLACEHOLDER_CHAR_OLD: char = '\u{EEEE}';

pub fn TRUECOLOR(r: u8, g: u8, b: u8) -> u32 {
    1 << 24 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub fn IS_TRUECOL(c: u32) -> bool {
    (c & (1 << 24)) != 0
}

bitflags! {
    #[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TermMode: u32 {
        const Wrap         = 1 << 0;
        const Insert       = 1 << 1;
        const Altscreen    = 1 << 2;
        const Crlf         = 1 << 3;
        const Echo         = 1 << 4;
        const Print        = 1 << 5;
        const Utf8         = 1 << 6;
        const Sixel        = 1 << 7;
        const SixelCurRT   = 1 << 8;
        const SixelSDM     = 1 << 9;
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CursorMovement {
    CursorSave = 0,
    CursorLoad = 1,
}

bitflags! {
    #[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CursorState: u32 {
        const Default  = 0;
        const WrapNext = 1;
        const Origin   = 2;
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub enum Charset {
    #[default]
    Graphic0 = 0,
    Graphic1 = 1,
    Uk = 2,
    Usa = 3,
    Multi = 4,
    Ger = 5,
    Fin = 6,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Vec2 {
    pub x: isize,
    pub y: isize,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    #[default]
    Idle = 0,
    Empty = 1,
    Ready = 2,
    Removed = 3,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionType {
    #[default]
    Regular = 1,
    Rectangular = 2,
}

#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub mode: SelectionMode,
    pub type_: SelectionType,
    pub snap: i32,
    pub nb: Vec2, // normalized beginning
    pub ne: Vec2, // normalized end
    pub ob: Vec2, // original beginning
    pub oe: Vec2, // original end
    pub alt: bool,
}

impl Default for Selection {
    // Mirrors st's selinit: a zeroed origin would mark cell (0, 0) as selected.
    fn default() -> Self {
        Self {
            mode: SelectionMode::Idle,
            type_: SelectionType::default(),
            snap: 0,
            nb: Vec2::default(),
            ne: Vec2::default(),
            ob: Vec2 { x: -1, y: 0 },
            oe: Vec2::default(),
            alt: false,
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct TCursor {
    pub attr: Glyph,
    pub x: usize,
    pub y: usize,
    pub state: CursorState,
}

pub type Line = Box<[Glyph]>;

#[derive(Debug, Clone, Copy)]
pub struct Image {
    pub x: usize,
    pub y: usize,
    pub cols: usize,
    pub rows: usize,
}

// ── TermState ─────────────────────────────────────────────────────────────────

#[derive(Default, Debug)]
pub struct TermState {
    pub _term_ptr: *mut Term,   // pointer to the terminal state
    pub row: usize,             // number of rows
    pub col: usize,             // number of columns
    pub pixw: usize,            // width of the text area in pixels
    pub pixh: usize,            // height of the text area in pixels
    pub line: Vec<Line>,        // the main screen buffer
    pub alt: Vec<Line>,         // the alternate screen buffer
    pub dirty: Vec<bool>,       // dirtyness of lines
    pub c: TCursor,             // cursor
    pub ocx: usize,             // old cursor col
    pub ocy: usize,             // old cursor row
    pub top: usize,             // top scroll limit
    pub bot: usize,             // bottom scroll limit
    pub mode: TermMode,         // terminal mode flags
    pub trantbl: [Charset; 4],  // charset table translation
    pub charset: usize,         // current charset
    pub icharset: u32,          // selected charset for sequence
    pub images: Vec<Image>,     // Sixel images
    pub images_alt: Vec<Image>, // Sixel images in the alternate screen
    pub lastc: char,            // last printed char outside of sequence, 0 if control
    pub sel: Selection,
    pub tabs: Vec<bool>,

    // outside of st's "pure" implementation
    stored_cursors: [TCursor; 2], // saved cursors for normal and alternate screen
}

impl TermState {
    /// Check if any cell in the terminal has the specified attribute set.
    pub fn tattrset(&mut self, attr: GlyphAttribute) -> bool {
        self.line
            .iter()
            .any(|row| row.iter().any(|cell| cell.mode.contains(attr)))
    }

    pub fn tsetdirt(&mut self, top: usize, bot: usize) {
        let top = top.min(self.row - 1);
        let bot = bot.min(self.row - 1);

        for i in top..=bot {
            self.dirty[i] = true;
        }
    }

    /// Mark all lines containing any glyph with the specified attribute as dirty.
    pub fn tsetdirtattr(&mut self, attr: GlyphAttribute) {
        self.line.iter().enumerate().for_each(|(row, line)| {
            if line.iter().any(|cell| cell.mode.contains(attr)) {
                self.dirty[row] = true;
            }
        });
    }

    pub fn tsetsixelattr(line: &mut Line, x1: usize, x2: usize) {
        for x in x1..=x2 {
            line[x].mode.insert(GlyphAttribute::ATTR_SIXEL);
        }
    }

    pub fn tfulldirt(&mut self) {
        self.tsync_end();
        self.tsetdirt(0, self.row - 1);
    }

    pub fn tcursor(&mut self, mode: CursorMovement) {
        let alt = if self.mode.contains(TermMode::Altscreen) {
            1
        } else {
            0
        };

        match mode {
            CursorMovement::CursorSave => {
                self.stored_cursors[alt] = self.c;
            }
            CursorMovement::CursorLoad => {
                let c = self.stored_cursors[alt];

                self.c = c;
                self.tmoveto(c.x, c.y);
            }
        }
    }

    pub fn tresetcursor(&mut self) {
        self.c = TCursor::default();
    }

    pub fn treset(&mut self) {
        self.tresetcursor();

        // memset
        self.tabs.iter_mut().for_each(|t| *t = false);

        for i in (config::TABSPACES..self.col).step_by(config::TABSPACES) {
            self.tabs[i] = true;
        }

        self.top = 0;
        self.bot = self.row - 1;
        self.mode = TermMode::Wrap | TermMode::Utf8;

        self.trantbl = [Charset::Usa; 4];
        self.charset = 0;

        for _ in 0..2 {
            self.tmoveto(0, 0);
            self.tcursor(CursorMovement::CursorSave);
            self.tclearregion(0, 0, self.col - 1, self.row - 1);
            self.tdeleteimages();
            self.tswapscreen();
        }
    }

    pub fn tisaltscr(&self) -> bool {
        self.mode.contains(TermMode::Altscreen)
    }

    pub fn tswapscreen(&mut self) {
        std::mem::swap(&mut self.line, &mut self.alt);
        std::mem::swap(&mut self.images, &mut self.images_alt);
        self.mode.toggle(TermMode::Altscreen);
        self.tfulldirt();
    }

    pub fn tscrolldown(&mut self, orig: usize, n: usize) {
        // ImageList *im, *next;

        let n = n.min(self.bot - orig + 1);

        self.tsetdirt(orig, self.bot - n);
        self.tclearregion(0, self.bot - n + 1, self.col - 1, self.bot);

        // TODO: Check if this range is correct
        for i in (orig + n..=self.bot).rev() {
            self.line.swap(i, i - n);
        }

        /* move images, if they are inside the scrolling region */
        // let itop = orig;
        // let ibot = bot;
        // for (im = term.images; im; im = next) {
        // 	next = im->next;
        // 	if (im->y >= itop && im->y <= ibot) {
        // 		im->y += n;
        // 		if (im->y > ibot) {
        // 			delete_image(im);
        // 		}
        // 	}
        // }
        //

        self.selscroll(orig, n as isize);
    }

    pub fn tscrollup(&mut self, orig: usize, n: usize) {
        // ImageList *im, *next;

        let n = n.min(self.bot - orig + 1);

        self.tclearregion(0, orig, self.col - 1, orig + n - 1);
        self.tsetdirt(orig + n, self.bot);

        if let Some(range) = self.bot.checked_sub(n) {
            for i in orig..=range {
                self.line.swap(i, i + n);
            }
        }

        /* move images, if they are inside the scrolling region */
        // let itop = orig;
        // let ibot = bot;
        // for (im = self.images; im; im = next) {
        // 	next = im->next;
        // 	if (im->y >= itop && im->y <= ibot) {
        // 		im->y -= n;
        // 		if (im->y < itop) {
        // 			delete_image(im);
        // 		}
        // 	}
        // }

        self.selscroll(orig, -(n as isize));
    }

    pub fn selscroll(&mut self, orig: usize, n: isize) {
        let sel = &mut self.sel;

        if sel.mode == SelectionMode::Removed || sel.alt != self.mode.contains(TermMode::Altscreen)
        {
            return;
        }

        let valid_b_range = (orig..=self.bot).contains(&(sel.nb.y as usize));
        let valid_e_range = (orig..=self.bot).contains(&(sel.ne.y as usize));

        if valid_b_range != valid_e_range {
            self.selclear();
        } else if valid_b_range {
            sel.ob.y += n;
            sel.oe.y += n;

            if sel.ob.y < self.top as isize
                || sel.ob.y > self.bot as isize
                || sel.oe.y < self.top as isize
                || sel.oe.y > self.bot as isize
            {
                self.selclear();
            } else {
                self.selnormalize();
            }
        }
    }

    pub fn tnewline(&mut self, first_col: bool) {
        let mut y = self.c.y;

        if y == self.bot {
            self.tscrollup(self.top, 1);
        } else {
            y += 1;
        }

        let col = if first_col { 0 } else { self.c.x };

        self.tmoveto(col, y);
    }

    pub fn tmoveato(&mut self, x: usize, y: usize) {
        let origin = if self.c.state.contains(CursorState::Origin) {
            self.top
        } else {
            0
        };

        self.tmoveto(x, y + origin);
    }

    pub fn tmoveto(&mut self, x: usize, y: usize) {
        let (miny, maxy) = if self.c.state.contains(CursorState::Origin) {
            (self.top, self.bot)
        } else {
            (0, self.row - 1)
        };

        self.c.state.remove(CursorState::WrapNext);
        self.c.x = x.max(0).min(self.col - 1);
        self.c.y = y.max(miny).min(maxy);
    }

    pub fn tsetchar(&mut self, u: char, attr: &Glyph, x: usize, y: usize) {
        #[rustfmt::skip]
        const VT100_0: [char; 62] = [
	        /* 0x41 - 0x7e */
	        '↑', '↓', '→', '←', '█', '▚', '☃',      /* A - G */
	        '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   /* H - O */
	        '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   /* P - W */
	        '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   '\0',   ' ', /* X - _ */
	        '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', /* ` - g */
	        '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', /* h - o */
	        '⎻', '─', '⎼', '⎽', '├', '┤', '┴', '┬', /* p - w */
	        '│', '≤', '≥', 'π', '≠', '£', '·',      /* x - ~ */
	];

        // The table is proudly stolen from rxvt (and from st)

        let u = if self.trantbl[self.charset] == Charset::Graphic0 && matches!(u, 'A'..='~') {
            let mut buffer = [0u8; 4];
            let v = VT100_0[(u as usize) - 0x41];
            v.encode_utf8(&mut buffer);

            match utf8decode(&buffer) {
                Some((c, _)) => c,
                None => u,
            }
        } else {
            u
        };

        if self.line[y][x].mode.contains(GlyphAttribute::ATTR_WIDE) {
            if x + 1 < self.col {
                self.line[y][x + 1].u = ' ';
                self.line[y][x + 1].mode &= !GlyphAttribute::ATTR_WDUMMY;
            }
        } else if self.line[y][x].mode.contains(GlyphAttribute::ATTR_WDUMMY) {
            self.line[y][x - 1].u = ' ';
            self.line[y][x - 1].mode.remove(GlyphAttribute::ATTR_WIDE);
        }

        let is_classic_placeholder = self.line[y][x].tgetisclassicplaceholder();

        if u == ' '
            && self.line[y][x].mode.contains(GlyphAttribute::ATTR_IMAGE)
            && is_classic_placeholder
        {
            self.line[y][x].bg = attr.bg;
            self.dirty[y] = true;
            return;
        }

        self.dirty[y] = true;
        self.line[y][x] = *attr;
        self.line[y][x].u = u;

        if u == IMAGE_PLACEHOLDER_CHAR || u == IMAGE_PLACEHOLDER_CHAR_OLD {
            self.line[y][x].u = 0 as char;
            self.line[y][x].mode.insert(GlyphAttribute::ATTR_IMAGE);
        } else if isboxdraw(u) {
            self.line[y][x].mode.insert(GlyphAttribute::ATTR_BOXDRAW);
        }
    }

    pub fn tclearregion(&mut self, x1: usize, y1: usize, x2: usize, y2: usize) {
        let (x1, x2) = if x1 > x2 { (x2, x1) } else { (x1, x2) };
        let (y1, y2) = if y1 > y2 { (y2, y1) } else { (y1, y2) };

        let x1 = x1.min(self.col - 1);
        let x2 = x2.min(self.col - 1);
        let y1 = y1.min(self.row - 1);
        let y2 = y2.min(self.row - 1);

        for y in y1..=y2 {
            self.dirty[y] = true;

            for x in x1..=x2 {
                if self.selected(x, y) {
                    self.selclear();
                }

                let gp = &mut self.line[y][x];

                gp.fg = self.c.attr.fg;
                gp.bg = self.c.attr.bg;
                gp.decoration = self.c.attr.decoration;
                gp.mode = GlyphAttribute::empty();
                gp.u = ' ';
            }
        }
    }

    /// Fills a rectangle area with an image placeholder. The starting point is the
    /// cursor. Adds empty lines if needed. The placeholder will be marked as
    /// classic.
    pub fn tcreateimgplaceholder(
        &mut self,
        image_id: u32,
        placement_id: usize,
        cols: usize,
        rows: usize,
        do_not_move_cursor: bool,
        mut text_underneath: Option<&mut [Glyph]>,
    ) {
        for row in 0..rows {
            let y = self.c.y;
            self.dirty[y] = true;

            for col in 0..cols {
                let x = self.c.x + col;

                if x >= self.col {
                    break;
                }

                if self.selected(x, y) {
                    self.selclear();
                }

                let gp = &mut self.line[y][x];

                if let Some(ref mut text_underneath) = text_underneath {
                    let mut to_save = gp as &Glyph;

                    // If there is already a classic placeholder,
                    // use the text underneath it. This will leave
                    // holes in images, but at least we are
                    // guaranteed to restore the original text.

                    if gp.mode.contains(GlyphAttribute::ATTR_IMAGE) && gp.tgetisclassicplaceholder()
                    {
                        let under = gr_get_glyph_underneath_image(
                            gp.tgetimgid(),
                            gp.tgetimgplacementid(),
                            gp.tgetimgcol(),
                            gp.tgetimgrow(),
                        );

                        if let Some(under) = under {
                            to_save = under;
                        }
                    }

                    text_underneath[cols * row + col] = *to_save;
                }

                gp.mode = GlyphAttribute::ATTR_IMAGE;
                gp.u = 0 as char;
                gp.tsetimgrow(row + 1);
                gp.tsetimgcol(col + 1);
                gp.tsetimgid(image_id);
                gp.tsetimgplacementid(placement_id as u32);
                gp.tsetimgdiacriticcount(3);
                gp.tsetisclassicplaceholder(1);
            }

            if do_not_move_cursor && y == self.row - 1 {
                break;
            }

            if row != rows - 1 {
                self.tnewline(false);
            }
        }

        if do_not_move_cursor {
            self.tmoveto(self.c.x, self.c.y - rows + 1);
        } else {
            // Move the cursor beyond the last column, as required by the
            // protocol. If the cursor goes beyond the screen edge, insert a
            // newline to match the behavior of kitty.
            if self.c.x + cols >= self.col {
                self.tnewline(true);
            } else {
                self.tmoveto(self.c.x + cols, self.c.y);
            }
        }
    }

    pub fn tresize(&mut self, col: usize, row: usize) {
        let minrow = row.min(self.row);
        let mincol = col.min(self.col);

        if col < 1 || row < 1 {
            // ERR: invalid size
            return;
        }

        // scroll both screens independently
        if row < self.row {
            self.tcursor(CursorMovement::CursorSave);
            self.tsetscroll(0, self.row - 1);

            for _ in 0..2 {
                if self.c.y >= row {
                    self.tscrollup(0, self.c.y - row + 1);
                }

                // NOTE:
                // There should be no need to deallocate the lines, as they are
                // Box<[Glyph]> and will be dropped automatically when the Vec
                // is resized.
                //
                // for _j in row..self.row {
                //     // free(self.line[j]);
                // }

                self.tswapscreen();
                self.tcursor(CursorMovement::CursorLoad);
            }
        }

        self.line
            .resize_with(row, || vec![Glyph::default(); col].into_boxed_slice());
        self.alt
            .resize_with(row, || vec![Glyph::default(); col].into_boxed_slice());

        self.dirty.resize(row, true);
        self.tabs.resize(col, true);

        fn resize_boxed_sliced(line: &mut Line, new_len: usize) {
            let mut vec = line.to_vec();
            vec.resize(new_len, Glyph::default());
            *line = vec.into_boxed_slice();
        }

        // resize each row to new width, zero-pad if needed
        for y in 0..minrow {
            resize_boxed_sliced(&mut self.line[y], col);
            resize_boxed_sliced(&mut self.alt[y], col);
        }

        // allocate any new rows
        for y in minrow..row {
            self.line[y] = vec![Glyph::default(); col].into_boxed_slice();
            self.alt[y] = vec![Glyph::default(); col].into_boxed_slice();
        }

        if col > self.col {
            let last_tab = (1..self.col).rev().find(|&i| self.tabs[i]).unwrap_or(0);

            for i in (last_tab..col).step_by(config::TABSPACES) {
                self.tabs[i] = true;
            }
        }

        self.col = col;
        self.row = row;

        // reset scrolling region
        self.tsetscroll(0, row - 1);

        // clearing both screens (it makes dirty all lines)

        for _ in 0..2 {
            self.tmoveto(self.c.x, self.c.y);
            self.tcursor(CursorMovement::CursorSave);

            if mincol < col && 0 < minrow {
                self.tclearregion(mincol, 0, col - 1, minrow - 1);
            }

            if 0 < col && minrow < row {
                self.tclearregion(0, minrow, col - 1, row - 1);
            }

            self.tswapscreen();
            self.tcursor(CursorMovement::CursorLoad);
        }

        // expand images into new terxt cells

        for _ in 0..2 {
            for image in &self.images {
                if image.y >= self.row {
                    // TODO:  delete_image(image);
                    continue;
                }

                let _line = self.line[image.y].as_mut();
                let x2 = (image.x + image.cols).min(self.col) - 1;

                if mincol < col && x2 >= mincol && image.x < col {
                    // TODO: self.tsetsixelattr(line, image.x.max(mincol), x2);
                }
            }

            self.tswapscreen();
        }
    }

    pub fn tsetscroll(&mut self, t: usize, b: usize) {
        let temp;

        let mut t = t.max(0).min(self.row - 1);
        let mut b = b.max(0).min(self.row - 1);

        if t > b {
            temp = t;
            t = b;
            b = temp;
        }

        self.top = t;
        self.bot = b;
    }

    fn selclear(&mut self) {
        if self.sel.mode == SelectionMode::Removed {
            return;
        }

        self.selremove();
        self.tsetdirt(self.sel.nb.y as usize, self.sel.ne.y as usize);
    }

    fn selnormalize(&mut self) {
        let sel = &mut self.sel;

        if sel.type_ == SelectionType::Regular && sel.ob.y != sel.oe.y {
            sel.nb.x = if sel.ob.y < sel.oe.y {
                sel.ob.x
            } else {
                sel.oe.x
            };

            sel.ne.x = if sel.ob.y < sel.oe.y {
                sel.oe.x
            } else {
                sel.ob.x
            };
        } else {
            sel.nb.x = sel.ob.x.min(sel.oe.x);
            sel.ne.x = sel.ob.x.max(sel.oe.x);
        }
        sel.nb.y = sel.ob.y.min(sel.oe.y);
        sel.ne.y = sel.ob.y.max(sel.oe.y);

        // selsnap(&sel.nb.x, &sel.nb.y, -1);
        // selsnap(&sel.ne.x, &sel.ne.y, +1);

        /* expand selection over line breaks */
        if sel.type_ == SelectionType::Rectangular {
            return;
        }

        let sel = &self.sel;

        let i = self.tlinelen(sel.nb.y as usize) as isize;
        let ne_len = self.tlinelen(sel.ne.y as usize) as isize;

        let sel = &mut self.sel;

        if i < sel.nb.x {
            sel.nb.x = i;
        }

        if ne_len <= sel.ne.x {
            sel.ne.x = (self.col - 1) as isize;
        }
    }

    fn selremove(&mut self) {
        self.sel.mode = SelectionMode::Removed;
    }

    fn tlinelen(&self, y: usize) -> usize {
        let mut i = self.col;

        if self.line[y][i - 1].mode.contains(GlyphAttribute::ATTR_WRAP) {
            return i;
        }

        while i > 0 && self.line[y][i - 1].u == ' ' {
            i -= 1;
        }

        return i;
    }

    pub fn tsync_begin(&self) {
        unsafe {
            SUTV = Some(std::time::Instant::now());
            SU = 1;
        }
    }

    pub fn tsync_end(&self) {
        unsafe { SU = 0 };
    }

    pub fn selected(&self, x: usize, y: usize) -> bool {
        let sel = &self.sel;
        let y_inside = (sel.nb.y..=sel.ne.y).contains(&(y as isize));
        let x_inside = (sel.nb.x..=sel.ne.x).contains(&(x as isize));

        // sel.ob.x == -1 => SelectionMode::SEL_REMOVED
        if matches!(sel.mode, SelectionMode::Empty | SelectionMode::Removed) || sel.ob.x == -1 {
            return false;
        }

        if sel.alt != self.mode.contains(TermMode::Altscreen) {
            return false;
        }

        if sel.type_ == SelectionType::Rectangular {
            return y_inside && x_inside;
        }

        return y_inside
            && (y as isize != sel.nb.y || x as isize >= sel.nb.x)
            && (y as isize != sel.ne.y || x as isize <= sel.ne.x);
    }

    pub fn tdeleteimages(&self) {
        // TODO: delete all images in the current screen
    }

    pub fn ttyresize(&mut self, tw: usize, th: usize) {
        self.pixw = tw;
        self.pixh = th;

        let w = libc::winsize {
            ws_row: self.row as u16,
            ws_col: self.col as u16,
            ws_xpixel: tw as u16,
            ws_ypixel: th as u16,
        };

        unsafe {
            if libc::ioctl(CMDFD, libc::TIOCSWINSZ, &w) < 0 {
                panic!(
                    "Couldn't set window size: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }

    /// Write bytes directly to the pty (no echo processing).
    pub fn ttywrite_pty(&mut self, buffer: &[u8]) {
        if !self.mode.contains(TermMode::Crlf) {
            self.ttywriteraw_pty(buffer);
            return;
        }

        let len = buffer.len();
        // This is similar to how the kernel handles ONLCR for ttys
        let mut i = 0;
        // TODO: check if this is correct
        while i < len {
            let c = buffer[i];

            if c == b'\r' {
                i += 1;
                // self.ttwriteraw(&"\r\n", 2);
            } else {
                let next = buffer[i..]
                    .iter()
                    .position(|&x| x == b'\r')
                    .unwrap_or(len - i)
                    + i;

                self.ttywriteraw_pty(&buffer[i..next]);
                i = next;
            }
        }
    }

    fn ttywriteraw_pty(&mut self, buffer: &[u8]) {
        unsafe { (*self._term_ptr).ttywriteraw_pty(buffer) }
    }

    pub fn tputc_char(&mut self, u: char) {
        let control = is_control(u);
        let width = if (u as u32) < 127 || !self.mode.contains(TermMode::Utf8) {
            1
        } else {
            if !control {
                unicode_width::UnicodeWidthChar::width(u).unwrap_or(1)
            } else {
                0
            }
        };

        if self.selected(self.c.x, self.c.y) {
            self.selclear();
        }

        if width == 0 {
            // Combining character – not properly supported; handle image diacritics
            if self.c.y == 0 && self.c.x == 0 {
                return;
            }

            let (gx, gy): (usize, usize);
            if self.c.x == 0 {
                gy = self.c.y - 1;
                gx = self.col - 1;
            } else if self.c.state.contains(CursorState::WrapNext) {
                gy = self.c.y;
                gx = self.c.x;
            } else {
                gy = self.c.y;
                gx = self.c.x - 1;
            }

            let num = diacritic_to_num(u);
            if num != 0 && self.line[gy][gx].mode.contains(GlyphAttribute::ATTR_IMAGE) {
                let diaccount = self.line[gy][gx].tgetimgdiacriticcount();

                if diaccount == 0 {
                    self.line[gy][gx].tsetimgrow(num as usize);
                } else if diaccount == 1 {
                    self.line[gy][gx].tsetimgcol(num as usize);
                } else if diaccount == 2 {
                    self.line[gy][gx].tsetimg4thbyteplus1(num);
                }

                self.line[gy][gx].tsetimgdiacriticcount(diaccount as i32 + 1);
            }
            self.lastc = u;
            return;
        }

        if self.mode.contains(TermMode::Wrap) && self.c.state.contains(CursorState::WrapNext) {
            let (cx, cy) = (self.c.x, self.c.y);
            self.line[cy][cx].mode |= GlyphAttribute::ATTR_WRAP;
            self.tnewline(true);
        }

        if self.mode.contains(TermMode::Insert) && (self.c.x + width as usize) < self.col {
            let (cx, cy) = (self.c.x, self.c.y);
            let move_count = self.col - cx - width as usize;
            self.line[cy].copy_within(cx..cx + move_count, cx + width as usize);
            self.line[cy][cx].mode &= !GlyphAttribute::ATTR_WIDE;
        }

        if self.c.x + width as usize > self.col {
            if self.mode.contains(TermMode::Wrap) {
                self.tnewline(true);
            } else {
                let w = width as usize;
                let col = self.col;
                self.tmoveto(col - w, self.c.y);
            }
        }

        let (cx, cy) = (self.c.x, self.c.y);
        self.tsetchar(u, &self.c.attr.clone(), cx, cy);
        self.lastc = u;

        let (cx, cy) = (self.c.x, self.c.y);
        if width == 2 {
            self.line[cy][cx].mode |= GlyphAttribute::ATTR_WIDE;
            if cx + 1 < self.col {
                // TOOD: check if mode == ATTR_WIDE is correct here due to being a bitwise field
                if self.line[cy][cx + 1].mode == GlyphAttribute::ATTR_WIDE && cx + 2 < self.col {
                    self.line[cy][cx + 2].u = ' ';
                    self.line[cy][cx + 2].mode &= !GlyphAttribute::ATTR_WDUMMY;
                }
                self.line[cy][cx + 1].u = '\0';
                self.line[cy][cx + 1].mode = GlyphAttribute::ATTR_WDUMMY;
            }
        }

        if cx + (width as usize) < self.col {
            self.tmoveto(cx + width as usize, cy);
        } else {
            self.c.state |= CursorState::WrapNext;
        }
    }

    pub fn tinsertblank(&mut self, n: usize) {
        let n = n.min(self.col - self.c.x);

        let src = self.c.x;
        let dst = self.c.x + n;

        let size = self.col - dst;
        let line = &mut self.line[self.c.y];

        line.copy_within(src..src + size, dst);
        self.tclearregion(src, self.c.y, dst - 1, self.c.y);
    }

    pub fn tinsertblankline(&mut self, n: usize) {
        if (self.top..=self.bot).contains(&self.c.y) {
            self.tscrolldown(self.c.y, n);
        }
    }

    pub fn tdumpline(&self, _n: usize) {
        // TODO: implement this
        // char buf[UTF_SIZ];
        // const Glyph *bp, *end;
        //
        // bp  = &term.line[n][0];
        // end = &bp[MIN(tlinelen(n), term.col) - 1];
        // if (bp != end || bp->u != ' ') {
        // 	for (; bp <= end; ++bp) {
        // 		tprinter(buf, utf8encode(bp->u, buf));
        // 	}
        // }
        // tprinter("\n", 1);
    }

    pub fn tdump(&self) {
        for i in 0..self.row {
            self.tdumpline(i);
        }
    }

    pub fn tdumpsel(&self) {
        // TODO:
        // char *ptr;
        //
        // if ((ptr = getsel())) {
        // 	tprinter(ptr, strlen(ptr));
        // 	free(ptr);
        // }
    }

    pub fn tsetmode(&mut self, private: bool, set: bool, _args: &[i32], _narg: usize) {
        let term = unsafe { &mut *self._term_ptr };

        for arg in _args {
            if !private {
                match arg {
                    // 0 -- not a mode (ignored)
                    0 => {}

                    // KAM -- Keyboard Action Mode (2)
                    // Set: lock the keyboard. Reset: unlock.
                    2 => term.xsetmode(set, WinMode::KbdLock),

                    // IRM -- Insert/Replace Mode (4)
                    // Set: insert, shifting the line right. Reset: replace.
                    4 => {
                        self.mode.set(TermMode::Insert, set);
                    }

                    // SRM -- Send/Receive Mode (12)
                    // Set: local echo off. Reset: local echo on.
                    12 => {
                        self.mode.set(TermMode::Echo, !set);
                    }

                    // LNM -- Line Feed/New Line Mode (20)
                    // Set: LF/VT/FF also do CR, and Return sends CR LF. Reset: plain line feed.
                    20 => {
                        self.mode.set(TermMode::Crlf, set);
                    }

                    _ => {
                        eprintln!("erresc: unknown set/reset mode {}\n", arg);
                    }
                }
            } else {
                match arg {
                    // DECCKM -- Application Cursor Keys (1)
                    // Set: cursor keys send SS3 (ESC O). Reset: they send CSI.
                    1 => {
                        term.xsetmode(set, WinMode::AppCursor);
                    }

                    // DECSCNM -- Reverse Video (5)
                    // Set: swap the default foreground and background.
                    5 => {
                        term.xsetmode(set, WinMode::Reverse);
                    }

                    // DECOM -- Origin Mode (6)
                    // Set: cursor addressing is relative to the scroll region. Homes the cursor.
                    6 => {
                        self.c.state.set(CursorState::Origin, set);
                        self.tmoveto(0, 0);
                    }

                    // DECAWM -- Auto-Wrap Mode (7)
                    // Set: printing past the last column wraps to the next line.
                    7 => {
                        self.mode.set(TermMode::Wrap, set);
                    }


                    // Ignored modes.
                    0  | // not a mode
                    2  | // DECANM -- ANSI/VT52 Mode
                    3  | // DECCOLM -- 132 Column Mode
                    4  | // DECSCLM -- Smooth Scroll
                    8  | // DECARM -- Auto-Repeat Keys
                    18 | // DECPFF -- Print Form Feed
                    19 | // DECPEX -- Print Extent (full screen)
                    42 | // DECNRCM -- National Replacement Character Sets
                    12   // att610 -- Blinking Cursor
                       => {}

                    // DECTCEM -- Text Cursor Enable Mode (25)
                    // Set: show the cursor. Reset: hide it.
                    25 => {
                        term.xsetmode(!set, WinMode::Hide);
                    }

                    // X10 mouse reporting (9): report button presses only, without modifiers. Ignored.
                    9 => {}

                    // X11 mouse reporting (1000): report button presses and releases.
                    1000 => {
                        // TODO: `xsetpointermotion(0);`
                        // seems like x11 specific code, so we can ignore it for now
                        // on all mouse related events.

                        term.xsetmode(false, WinMode::MODE_MOUSE);
                        term.xsetmode(set, WinMode::MouseButton);
                    }

                    // Cell motion mouse tracking (1002): also report motion while a button is held.
                    1002 => {
                        term.xsetmode(false, WinMode::MODE_MOUSE);
                        term.xsetmode(set, WinMode::MouseMotion);
                    }

                    // All motion mouse tracking (1003): report all motion, with or without buttons.
                    1003 => {
                        term.xsetmode(false, WinMode::MODE_MOUSE);
                        term.xsetmode(set, WinMode::MouseMany);
                    }

                    // Focus reporting (1004): send CSI I on focus in and CSI O on focus out.
                    1004 => {
                        term.xsetmode(set, WinMode::Focus);
                    }

                    // SGR mouse mode (1006): encode reports as CSI < b ; x ; y M/m instead of CSI M Cb Cx Cy.
                    1006 => {
                        term.xsetmode(set, WinMode::MouseSGR);
                    }

                    // Meta sends eight bits (1034): Alt sets the high bit of the key byte.
                    1034 => {
                        term.xsetmode(set, WinMode::EightBit);
                    }



                    // Alternate screen buffer.
                    // - 47: switch buffers.
                    // - 1047: switch buffers, clearing the alternate screen when leaving it.
                    // - 1049: save the cursor (DECSC) and switch to a cleared alternate screen;
                    //   reset switches back and restores the cursor (DECRC).
                    47   |
                    1047 |
                    1049
                    => {
                        let cursor_mode = match set {
                            true => CursorMovement::CursorSave,
                            false => CursorMovement::CursorLoad,
                        };

                        if *arg == 1049 {
                            self.tcursor(cursor_mode);
                        }

                        let alt = self.mode.contains(TermMode::Altscreen);

                        if alt {
                            self.tclearregion(0, 0, self.col - 1, self.row - 1);
                        }

                        if set ^ alt {
                            self.tswapscreen();
                        }


                        if *arg == 1049 {
                            self.tcursor(cursor_mode);
                        }
                    }

                    // Save/restore cursor (1048): set saves like DECSC, reset restores like DECRC.
                    1048
                    => {
                        let cursor_mode = match set {
                            true => CursorMovement::CursorSave,
                            false => CursorMovement::CursorLoad,
                        };

                        self.tcursor(cursor_mode);
                    }

                    // Bracketed paste (2004): wrap pasted text in CSI 200 ~ and CSI 201 ~.
                    2004 => {
                        term.xsetmode(set, WinMode::BracketedPaste);
                    }

                    // Synchronized output (2026): set begins an update (BSU), reset ends it (ESU).
                    // While set, the screen keeps showing the last frame.
                    2026 => {
                        if set {
                            self.tsync_begin();
                        } else {
                            self.tsync_end();
                        }
                    }

                    // In-band resize notifications (2048): on resize, send
                    // CSI 48 ; rows ; cols ; height_px ; width_px t.
                    2048 => {
                        term.xsetmode(set, WinMode::ResizeNotification);
                    }


                    // Ignored mouse modes.
                    1001 | // Highlight mouse tracking; can hang the terminal by design
                    1005 | // UTF-8 mouse mode; confuses applications that don't expect UTF-8
                    1015   // urxvt mouse mode; can be mistaken for other control sequences
                    => {}

                    // DECSDM -- Sixel Display Mode (80)
                    // Set: draw sixel images at the top-left corner without scrolling.
                    80 => {
                        self.mode.set(TermMode::SixelSDM, set);
                    }

                    // Sixel cursor placement (8452): set leaves the cursor to the right of the image
                    // instead of below it.
                    8452 => {
                        self.mode.set(TermMode::SixelCurRT, set);
                    }

                    _ => {
                        eprintln!("erresc: unknown set/reset private mode {}\n", arg);
                    }
                }
            }
        }
    }

    pub fn tsetattr(&mut self, attr: &[i32], sub: &[bool], l: usize) {
        let mut i = 0;
        while i < l {
            let a = attr[i] as u32;

            match a {
                // 0 -- Reset all attributes and colors
                0 => {
                    self.c.attr.mode &= !(GlyphAttribute::ATTR_BOLD
                        | GlyphAttribute::ATTR_FAINT
                        | GlyphAttribute::ATTR_ITALIC
                        | GlyphAttribute::ATTR_UNDERLINE
                        | GlyphAttribute::ATTR_BLINK
                        | GlyphAttribute::ATTR_REVERSE
                        | GlyphAttribute::ATTR_INVISIBLE
                        | GlyphAttribute::ATTR_STRUCK);

                    self.c.attr.fg = config::DEFAULTFG;
                    self.c.attr.bg = config::DEFAULTBG;
                    self.c.attr.decoration = DECOR_DEFAULT_COLOR;
                }

                // 1 -- Bold
                1 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_BOLD;
                }

                // 2 -- Faint (decreased intensity)
                2 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_FAINT;
                }

                // 3 -- Italic
                3 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_ITALIC;
                }

                // 4 -- Underline. The style comes as a subparameter: 4:Ps
                // - Ps = 0: no underline. 1: single. 2: double. 3: curly. 4: dotted. 5: dashed.
                4 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_UNDERLINE;


                    if i + 1 < l && sub[i + 1]  {
                        i += 1;
                        let idx = attr[i] as u32;

                        if matches!(idx, 1..=5) {
                            let g = &mut self.c.attr;

                            tsetdecorstyle(g, idx);
                        } else if idx == 0 {
                            self.c.attr.mode.remove(GlyphAttribute::ATTR_UNDERLINE);

                            let g = &mut self.c.attr;
                            tsetdecorstyle(g, 0);
                        } else {
                            eprintln!("erresc: unknown underline style {}", idx);
                        }
                    } else {
                        let g = &mut self.c.attr;
                        tsetdecorstyle(g, 1);
                    }
                }

                // TODO: implement slow and rapid blink
                5 | // 5 -- Slow blink
                6   // 6 -- Rapid blink
                => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_BLINK;
                }

                // 7 -- Inverse (swap foreground and background)
                7 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_REVERSE;
                }

                // 8 -- Invisible (hidden)
                8 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_INVISIBLE;
                }

                // 9 -- Crossed-out (strikethrough)
                9 => {
                    self.c.attr.mode |= GlyphAttribute::ATTR_STRUCK;
                }

                // 22 -- Normal intensity (neither bold nor faint)
                22 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_BOLD | GlyphAttribute::ATTR_FAINT);
                }

                // 23 -- Not italic
                23 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_ITALIC);
                }

                // 24 -- Not underlined
                24 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_UNDERLINE);

                    let g = &mut self.c.attr;
                    tsetdecorstyle(g, 0);
                }

                // 25 -- Not blinking
                25 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_BLINK);
                }

                // 27 -- Not inverse
                27 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_REVERSE);
                }

                // 28 -- Visible (not hidden)
                28 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_INVISIBLE);
                }

                // 29 -- Not crossed-out
                29 => {
                    self.c.attr.mode.remove(GlyphAttribute::ATTR_STRUCK);
                }

                // 38 -- Set foreground color
                // - 38 ; 5 ; Ps or 38 : 5 : Ps: indexed color 0-255.
                // - 38 ; 2 ; Pr ; Pg ; Pb or 38 : 2 : Pi : Pr : Pg : Pb: direct RGB (Pi = colorspace id).
                38 => {
                    let idx = tdefcolor(&attr, &mut i);

                    if idx >= 0 {
                        self.c.attr.fg = idx as u32;
                    }
                }

                // 39 -- Default foreground color
                39 => {
                    self.c.attr.fg = config::DEFAULTFG;
                }

                // 48 -- Set background color, same parameters as 38
                48 => {
                    let idx = tdefcolor(&attr, &mut i);

                    if idx >= 0 {
                        self.c.attr.bg = idx as u32;
                    }
                }

                // 49 -- Default background color
                49 => {
                    self.c.attr.bg = config::DEFAULTBG;
                }

                // 58 -- Set underline color, same parameters as 38
                58 => {
                    let idx = tdefcolor(&attr, &mut i);

                    if idx >= 0 {
                        let g = &mut self.c.attr;
                        tsetdecorcolor(g, idx as u32);
                    }
                }

                // 59 -- Default underline color
                59 => {
                    let g = &mut self.c.attr;
                    tsetdecorcolor(g, DECOR_DEFAULT_COLOR);
                }

                // 30-37 / 40-47: foreground / background color 0-7.
                // 90-97 / 100-107: bright foreground / background color 8-15.
                _ => {
                    if matches!(a, 30..=37) {
                        self.c.attr.fg = a - 30;
                    } else if matches!(a, 40..=47) {
                        self.c.attr.bg = a - 40;
                    } else if matches!(a, 90..=97) {
                        self.c.attr.fg = a - 90 + 8;
                    } else if matches!(a, 100..=107) {
                        self.c.attr.bg = a - 100 + 8;
                    } else {
                        eprintln!("erresc(default): gfx attr {} unkwnon", a);
                        // TODO: CSI DUMP
                    }
                }
            }

            i += 1;
        }
    }

    pub fn tputtab(&mut self, count: isize) {
        let mut x = self.c.x;

        if count > 0 {
            while x < self.col && count > 0 {
                x += 1;
                while x < self.col && self.tabs[x] == false {
                    x += 1;
                }
            }
        } else if count < 0 {
            let mut count = count;

            while x > 0 && count < 0 {
                x -= 1;
                count += 1;

                while x > 0 && self.tabs[x] == false {
                    x -= 1;
                }
            }
        }

        self.c.x = x.min(self.col - 1)
    }

    pub fn tdeleteline(&mut self, n: usize) {
        if (self.top..=self.bot).contains(&self.c.y) {
            self.tscrollup(self.c.y, n);
        }
    }

    pub fn tdeletechar(&mut self, n: usize) {
        let n = n.min(self.col - self.c.x);

        let dst = self.c.x;
        let src = self.c.x + n;
        let size = self.col - src;
        let line = &mut self.line[self.c.y];

        // TODO: check if this is correct
        // memmove(&line[dst], &line[src], size * sizeof(Glyph));
        line.copy_within(src..src + size, dst);
        self.tclearregion(self.col - n, self.c.y, self.col - 1, self.c.y);
    }
}

// ── free helper functions ─────────────────────────────────────────────────────

fn diacritic_to_num(u: char) -> u32 {
    let code = u as u32;
    match code {
        0x305 => code - 0x305 + 1,
        0x30d..=0x30e => code - 0x30d + 2,
        0x310 => code - 0x310 + 4,
        0x312 => code - 0x312 + 5,
        0x33d..=0x33f => code - 0x33d + 6,
        0x346 => code - 0x346 + 9,
        0x34a..=0x34c => code - 0x34a + 10,
        0x350..=0x352 => code - 0x350 + 13,
        0x357 => code - 0x357 + 16,
        0x35b => code - 0x35b + 17,
        0x363..=0x36f => code - 0x363 + 18,
        0x483..=0x487 => code - 0x483 + 31,
        0x592..=0x595 => code - 0x592 + 36,
        0x597..=0x599 => code - 0x597 + 40,
        0x59c..=0x5a1 => code - 0x59c + 43,
        0x5a8..=0x5a9 => code - 0x5a8 + 49,
        0x5ab..=0x5ac => code - 0x5ab + 51,
        0x5af => code - 0x5af + 53,
        0x5c4 => code - 0x5c4 + 54,
        0x610..=0x617 => code - 0x610 + 55,
        0x657..=0x65b => code - 0x657 + 63,
        0x65d..=0x65e => code - 0x65d + 68,
        0x6d6..=0x6dc => code - 0x6d6 + 70,
        0x6df..=0x6e2 => code - 0x6df + 77,
        0x6e4 => code - 0x6e4 + 81,
        0x6e7..=0x6e8 => code - 0x6e7 + 82,
        0x6eb..=0x6ec => code - 0x6eb + 84,
        0x730 => code - 0x730 + 86,
        0x732..=0x733 => code - 0x732 + 87,
        0x735..=0x736 => code - 0x735 + 89,
        0x73a => code - 0x73a + 91,
        0x73d => code - 0x73d + 92,
        0x73f..=0x741 => code - 0x73f + 93,
        0x743 => code - 0x743 + 96,
        0x745 => code - 0x745 + 97,
        0x747 => code - 0x747 + 98,
        0x749..=0x74a => code - 0x749 + 99,
        0x7eb..=0x7f1 => code - 0x7eb + 101,
        0x7f3 => code - 0x7f3 + 108,
        0x816..=0x819 => code - 0x816 + 109,
        0x81b..=0x823 => code - 0x81b + 113,
        0x825..=0x827 => code - 0x825 + 122,
        0x829..=0x82d => code - 0x829 + 125,
        0x951 => code - 0x951 + 130,
        0x953..=0x954 => code - 0x953 + 131,
        0xf82..=0xf83 => code - 0xf82 + 133,
        0xf86..=0xf87 => code - 0xf86 + 135,
        0x135d..=0x135f => code - 0x135d + 137,
        0x17dd => code - 0x17dd + 140,
        0x193a => code - 0x193a + 141,
        0x1a17 => code - 0x1a17 + 142,
        0x1a75..=0x1a7c => code - 0x1a75 + 143,
        0x1b6b => code - 0x1b6b + 151,
        0x1b6d..=0x1b73 => code - 0x1b6d + 152,
        0x1cd0..=0x1cd2 => code - 0x1cd0 + 159,
        0x1cda..=0x1cdb => code - 0x1cda + 162,
        0x1ce0 => code - 0x1ce0 + 164,
        0x1dc0..=0x1dc1 => code - 0x1dc0 + 165,
        0x1dc3..=0x1dc9 => code - 0x1dc3 + 167,
        0x1dcb..=0x1dcc => code - 0x1dcb + 174,
        0x1dd1..=0x1de6 => code - 0x1dd1 + 176,
        0x1dfe => code - 0x1dfe + 198,
        0x20d0..=0x20d1 => code - 0x20d0 + 199,
        0x20d4..=0x20d7 => code - 0x20d4 + 201,
        0x20db..=0x20dc => code - 0x20db + 205,
        0x20e1 => code - 0x20e1 + 207,
        0x20e7 => code - 0x20e7 + 208,
        0x20e9 => code - 0x20e9 + 209,
        0x20f0 => code - 0x20f0 + 210,
        0x2cef..=0x2cf1 => code - 0x2cef + 211,
        0x2de0..=0x2dff => code - 0x2de0 + 214,
        0xa66f => code - 0xa66f + 246,
        0xa67c..=0xa67d => code - 0xa67c + 247,
        0xa6f0..=0xa6f1 => code - 0xa6f0 + 249,
        0xa8e0..=0xa8f1 => code - 0xa8e0 + 251,
        0xaab0 => code - 0xaab0 + 269,
        0xaab2..=0xaab3 => code - 0xaab2 + 270,
        0xaab7..=0xaab8 => code - 0xaab7 + 272,
        0xaabe..=0xaabf => code - 0xaabe + 274,
        0xaac1 => code - 0xaac1 + 276,
        0xfe20..=0xfe26 => code - 0xfe20 + 277,
        0x10a0f => code - 0x10a0f + 284,
        0x10a38 => code - 0x10a38 + 285,
        0x1d185..=0x1d189 => code - 0x1d185 + 286,
        0x1d1aa..=0x1d1ad => code - 0x1d1aa + 291,
        0x1d242..=0x1d244 => code - 0x1d242 + 295,
        _ => 0,
    }
}

fn gr_get_glyph_underneath_image(
    _image_id: u32,
    _placement_id: u32,
    _col: u32,
    _row: u32,
) -> Option<&'static Glyph> {
    todo!()
}

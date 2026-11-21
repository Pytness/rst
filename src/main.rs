use glutin::config::ConfigTemplateBuilder;
use glutin_winit::DisplayBuilder;
use winit::event_loop::EventLoop;

use self::app::App;
use self::gl_handler::window_attributes;
use self::terminal::Term;

mod app;
mod boxdraw;
mod colors;
mod config;
mod csiesc;
mod font_registry;
mod gl_handler;
mod glyph;
mod graphics;
mod keymap;
mod kitty;
mod macros;
mod renderers;
mod sixel;
mod stresc;
mod term_state;
mod terminal;
mod text_manager;
mod utils;
mod win;

fn main() {
    let cols = 80;
    let rows = 24;

    let term = Term::new(cols, rows);

    let event_loop = EventLoop::new().expect("failed to create winit event loop");

    let template = ConfigTemplateBuilder::new()
        .with_alpha_size(8)
        .with_transparency(true);

    let display_builder = DisplayBuilder::new().with_window_attributes(Some(window_attributes()));

    let mut app = App::new(term, template, display_builder);

    // Set only once `term` lives inside `app`, which never moves again;
    // any earlier address would dangle.
    app.term.state._term_ptr = &mut app.term as *mut Term;

    match event_loop.run_app(&mut app) {
        Ok(_) => (),
        Err(e) => eprintln!("Application error: {e}"),
    };

    // process::exit below skips destructors, and GL/EGL must be torn down
    // on the main thread.
    drop(app);

    if let Some(code) = terminal::child_exit_code()
        && code > 0
    {
        std::process::exit(code);
    }
}

//! Images in messages: attached to one that is being written, small in one
//! that was sent, and large when pressed.

use super::glyph::*;
use super::mention::{links_in, mark, open_piece, pieces};
use super::parts::*;
use super::theme::*;
use crate::state::{Overlay, State};
use anyhow::Context as _;
use gpui_kit::component::input::{InlineTokenClickEvent, TextareaState};
use gpui_kit::*;
use image::{DynamicImage, Frame, RgbaImage, imageops};
use saihai_core::model::NewImage;
use std::io::Cursor;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Larger files are attached by their path, like any other file.
const LARGEST: u64 = 32 * 1024 * 1024;
/// How large the small ones are, in the message box and in a sent message.
const HELD: f32 = 64.;
const SENT: f32 = 120.;
/// The pixels of a small one, enough for both on a Retina display.
const PIXELS: u32 = 240;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Picture {
    /// Not sent yet.
    Held {
        name: SharedString,
        image: Arc<Image>,
    },
    /// The app's copy of one that was sent.
    Kept(Arc<Path>),
}

/// The formats images are taken in, going by the bytes and not by the name.
fn format_of(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Tiff => ImageFormat::Tiff,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        _ => return None,
    })
}

/// Whether a file goes by the name of an image.
fn looks_like_one(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        let known = ["png", "jpg", "jpeg", "gif", "webp", "tif", "tiff", "bmp"];
        known
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The name with the extension of what the file really is.
fn named(name: &str, format: ImageFormat) -> String {
    let path = Path::new(name);
    let fits = match path.extension().map(|e| e.to_ascii_lowercase()) {
        Some(e) if e == "jpeg" => format == ImageFormat::Jpeg,
        Some(e) if e == "tif" => format == ImageFormat::Tiff,
        Some(e) => e == format.extension(),
        None => false,
    };
    match fits {
        true => name.into(),
        false => path
            .with_extension(format.extension())
            .display()
            .to_string(),
    }
}

/// The name an image is known by in a message, unlike those of the others.
fn name_for(name: &str, format: ImageFormat, others: &[Picture]) -> SharedString {
    // Agents cannot look at these; they get another format.
    let format = match format {
        ImageFormat::Tiff | ImageFormat::Bmp => ImageFormat::Png,
        format => format,
    };
    let odd = |c: char| c.is_control() || matches!(c, '/' | '`' | '[' | ']');
    let name = named(name, format).replace(odd, "-");
    let name = name.trim_start_matches('.').trim();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "png"));
    let taken = |name: &str| others.iter().any(|other| other.name() == name);
    let next = (2..).map(|count| format!("{stem}-{count}.{extension}"));
    let mut names = std::iter::once(name.to_string()).chain(next);
    names.find(|name| !taken(name)).unwrap_or_default().into()
}

/// The text without a range, and without the spaces that only set it apart:
/// between Japanese words none stays, between others one.
pub fn without(text: &str, range: Range<usize>) -> (String, usize) {
    let (mut before, mut after) = (&text[..range.start], &text[range.end..]);
    if before.is_empty() || before.ends_with(' ') {
        after = after.trim_start_matches(' ');
    }
    if before
        .trim_end_matches(' ')
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_ascii())
    {
        before = before.trim_end_matches(' ');
    }
    (format!("{before}{after}"), before.len())
}

/// How a file is named in a message: from the repository, if it is in there.
fn path_words(path: &Path, repo: &Path) -> String {
    let inside = path.strip_prefix(repo).ok();
    let path = inside.filter(|p| !p.as_os_str().is_empty()).unwrap_or(path);
    format!("`{}`", path.display())
}

impl Picture {
    fn read(path: &Path) -> Option<(String, Image)> {
        let about = std::fs::metadata(path).ok()?;
        if !looks_like_one(path) || !about.is_file() || about.len() > LARGEST {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let format = format_of(&bytes)?;
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some((name, Image::from_bytes(format, bytes)))
    }

    pub fn name(&self) -> SharedString {
        match self {
            Self::Held { name, .. } => name.clone(),
            Self::Kept(path) => match path.file_name() {
                Some(name) => name.to_string_lossy().into_owned().into(),
                None => "image".into(),
            },
        }
    }

    /// In full size. Takes a while.
    pub fn decode(&self, renderer: SvgRenderer) -> anyhow::Result<Arc<RenderImage>> {
        match self {
            Self::Held { image, .. } => image.to_image_data(renderer),
            Self::Kept(path) => {
                let bytes = std::fs::read(path)?;
                let format = format_of(&bytes).context("not an image")?;
                Image::from_bytes(format, bytes).to_image_data(renderer)
            }
        }
    }

    /// As the agents get it: in a format they can look at.
    fn to_send(&self, renderer: SvgRenderer) -> anyhow::Result<NewImage> {
        let Self::Held { name, image } = self else {
            anyhow::bail!("this image was sent already");
        };
        if !matches!(image.format, ImageFormat::Tiff | ImageFormat::Bmp) {
            return Ok(NewImage {
                name: name.to_string(),
                bytes: image.bytes.clone(),
            });
        }
        let mut pixels = pixels(&*self.decode(renderer)?)?;
        // GPUI keeps blue first.
        pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
        let mut bytes = Vec::new();
        pixels.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)?;
        Ok(NewImage {
            name: name.to_string(),
            bytes,
        })
    }

    /// A square cut out of the middle. Pressing it shows all of the image.
    fn thumbnail(self, id: impl Into<ElementId>, side: f32) -> Stateful<Div> {
        let source = self.clone();
        let label = format!("Open {}", self.name());
        let missing = || {
            let icon = Glyph::File.draw(TEXT_MUTED);
            let place = div().size_full().flex().items_center().justify_center();
            place.child(icon).into_any_element()
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .tab_index(0)
            .flex_none()
            .size(px(side))
            .rounded(px(8.))
            .bg(PANEL)
            .border_1()
            .border_color(LINE_CARD)
            .cursor_pointer()
            .hover(|style| style.border_color(LINE_STRONG))
            .focus_visible(|style| style.border_color(ACCENT))
            .child(
                img(move |window: &mut Window, cx: &mut App| {
                    window.use_asset::<Thumbnail>(&source, cx)
                })
                .size_full()
                .rounded(px(7.))
                .with_fallback(missing),
            )
            .on_click(move |_, _, cx| State::show(Some(Overlay::Picture(self.clone())), cx))
    }
}

/// The first frame.
fn pixels(image: &RenderImage) -> anyhow::Result<RgbaImage> {
    let size = image.size(0);
    let bytes = image.as_bytes(0).context("an image without a frame")?;
    RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, bytes.to_vec())
        .context("an image of another size than it says")
}

/// Small copies, made once. A large image drawn small would flicker with
/// jagged lines, and take its full size in memory.
enum Thumbnail {}

impl Asset for Thumbnail {
    type Source = Picture;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let full = DynamicImage::from(pixels(&*source.decode(renderer)?)?);
            let small = full.resize_to_fill(PIXELS, PIXELS, imageops::FilterType::Triangle);
            let frame = Frame::new(small.into_rgba8());
            Ok(Arc::new(RenderImage::new(vec![frame])))
        }
    }
}

/// The images of a sent message.
pub fn sent(seq: i64, images: &[PathBuf]) -> Div {
    div()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(px(8.))
        .children(images.iter().enumerate().map(|(index, path)| {
            let id = SharedString::from(format!("image-{seq}-{index}"));
            Picture::Kept(path.as_path().into()).thumbnail(id, SENT)
        }))
}

/// Turns what was attached into what the engine takes.
pub fn to_send(pictures: &[Picture], renderer: SvgRenderer) -> anyhow::Result<Vec<NewImage>> {
    let each = pictures.iter().map(|p| p.to_send(renderer.clone()));
    each.collect()
}

/// The images attached to a message that is being written. Each is named where
/// it was put in the text, and is attached for as long as its name is there.
/// Other files that come along are named by their paths.
pub struct Pictures {
    /// Also those whose name was deleted: undoing that brings them back.
    all: Vec<Picture>,
    /// Addresses that were pasted.
    links: Vec<String>,
    input: Entity<TextareaState>,
    /// Files in here are named from here.
    repo: PathBuf,
    /// How many there were when this was last drawn.
    shown: usize,
}

impl Pictures {
    pub fn new(input: &Entity<TextareaState>, repo: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.observe(input, |this, _, cx| this.join(cx)).detach();
        Self {
            all: vec![],
            links: vec![],
            input: input.clone(),
            repo,
            shown: 0,
        }
    }

    /// The ones that are attached.
    pub fn held(&self, cx: &App) -> Vec<Picture> {
        if self.all.is_empty() {
            return vec![];
        }
        let text = self.input.read(cx).value();
        let named = |picture: &&Picture| text.contains(&mark(&picture.name()));
        self.all.iter().filter(named).cloned().collect()
    }

    /// Starts over, once the message is on its way.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.all.clear();
        self.links.clear();
        cx.notify();
    }

    /// Puts back what could not be sent. Its text has to be put back as well.
    pub fn give_back(&mut self, pictures: Vec<Picture>, cx: &mut Context<Self>) {
        self.all.splice(0..0, pictures);
        cx.notify();
    }

    /// Makes one piece of every name and address in the text.
    fn join(&mut self, cx: &mut Context<Self>) {
        let names: Vec<_> = self.all.iter().map(Picture::name).collect();
        self.input.update(cx, |input, cx| {
            let (text, at) = (input.value(), input.selected_range());
            let inside = |range: &Range<usize>| {
                let cuts = |at: usize| range.start < at && at < range.end;
                cuts(at.start) || cuts(at.end)
            };
            let content = pieces(&text, input.tokens(), &names, &self.links, inside);
            // Refused while Japanese is being converted; that ends in a change.
            let _ = input.set_tokens(content, cx);
        });
        let shown = self.held(cx).len();
        if shown != self.shown {
            self.shown = shown;
            cx.notify();
        }
    }

    /// Puts words where the cursor is, set apart from the others.
    fn put(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            let (text, at) = (input.value(), input.selected_range());
            let ahead = text.get(..at.start).unwrap_or_default();
            let behind = text.get(at.end..).unwrap_or_default();
            let apart = ahead.is_empty() || ahead.ends_with(char::is_whitespace);
            let before = if apart { "" } else { " " };
            let after = if behind.starts_with(' ') { "" } else { " " };
            input.replace(format!("{before}{words}{after}"), window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Attaches an image. Returns how it is named in the text.
    fn hold(&mut self, name: &str, image: Image) -> String {
        let name = name_for(name, image.format, &self.all);
        let mark = mark(&name);
        self.all.push(Picture::Held {
            name,
            image: Arc::new(image),
        });
        mark
    }

    /// Takes an image off, along with its name in the text.
    fn remove(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mark = mark(name);
        self.input.update(cx, |input, cx| {
            while let Some(at) = input.value().find(&mark) {
                let text = input.value();
                let (rest, start) = without(&text, at..at + mark.len());
                let end = text.len() - (rest.len() - start);
                input.set_selected_range(start..end, cx);
                input.replace("", window, cx);
            }
            input.focus(window, cx);
        });
    }

    /// Lets the person choose files.
    pub fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update_in(cx, |this, window, cx| this.add(paths, window, cx));
            }
        })
        .detach();
    }

    fn add(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async move {
            let read = |path: PathBuf| Picture::read(&path).ok_or(path);
            paths.into_iter().map(read).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let name = |file: Result<(String, Image), PathBuf>| match file {
                    Ok((name, image)) => this.hold(&name, image),
                    Err(path) => path_words(&path, &this.repo),
                };
                let words: Vec<String> = read.into_iter().map(name).collect();
                this.put(&words.join(" "), window, cx);
            });
        })
        .detach();
    }

    /// Takes images and addresses out of what is being pasted. Anything else is
    /// left to the input.
    pub fn paste(
        pictures: &Entity<Self>,
    ) -> impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + 'static {
        let pictures = pictures.clone();
        move |item, window, cx| {
            pictures.update(cx, |this, cx| {
                let mut taken = false;
                for entry in item.entries() {
                    match entry {
                        ClipboardEntry::Image(image) if format_of(&image.bytes).is_some() => {
                            let mark = this.hold("image", image.clone());
                            this.put(&mark, window, cx);
                            taken = true;
                        }
                        ClipboardEntry::ExternalPaths(files)
                            if files.paths().iter().any(|path| looks_like_one(path)) =>
                        {
                            this.add(files.paths().to_vec(), window, cx);
                            taken = true;
                        }
                        ClipboardEntry::String(words) if !taken => {
                            let text = words.text();
                            let links = links_in(text);
                            this.links.extend(links.iter().map(|link| link.to_string()));
                            if links == [text.trim()] {
                                this.put(links[0], window, cx);
                                taken = true;
                            }
                        }
                        _ => {}
                    }
                }
                taken
            })
        }
    }

    /// Shows what one of the pieces in the text stands for.
    pub fn open(
        pictures: &Entity<Self>,
    ) -> impl Fn(&InlineTokenClickEvent, &mut Window, &mut App) + 'static {
        let pictures = pictures.clone();
        move |event, _, cx| open_piece(event, &pictures.read(cx).held(cx), cx)
    }

    /// Lets files be dropped on the box a message is written in.
    pub fn around(pictures: &Entity<Self>, frame: Div) -> Div {
        let pictures = pictures.clone();
        frame
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(ACCENT))
            // After a key was pressed, nothing counts as being under the pointer
            // until it moves, and files that come from outside do not count.
            .on_drag_move::<ExternalPaths>(|event, window, cx| {
                if window.last_input_was_keyboard() {
                    let moved = PlatformInput::MouseMove(event.event.clone());
                    window.defer(cx, move |window, cx| {
                        window.dispatch_event(moved, cx);
                    });
                }
            })
            .on_drop(move |files: &ExternalPaths, window, cx| {
                pictures.update(cx, |this, cx| this.add(files.paths().to_vec(), window, cx));
            })
    }
}

impl Render for Pictures {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(12.))
            .children(
                self.held(cx)
                    .into_iter()
                    .enumerate()
                    .map(|(index, picture)| {
                        let name = picture.name();
                        let label = format!("Remove {name}");
                        let remove = icon_button(("remove-picture", index), Glyph::Close, label)
                            .icon(Glyph::Close.kit().size(px(12.)).text_color(TEXT))
                            .size(px(22.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove(&name, window, cx);
                            }));
                        div()
                            .relative()
                            .child(picture.thumbnail(("picture", index), HELD))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(4.))
                                    .right(px(4.))
                                    // Or the image under it would open as well.
                                    .occlude()
                                    .rounded(px(7.))
                                    .bg(BACKDROP.alpha(0.8))
                                    .border_1()
                                    .border_color(LINE_STRONG)
                                    .child(remove),
                            )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::mention::draw_piece;
    use super::*;
    use core::prelude::v1::test;
    use gpui_kit::component::input::{Backspace, Paste, Textarea, Undo};

    fn drawn(format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        let red = RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        let red = DynamicImage::from(red).into_rgb8();
        red.write_to(&mut Cursor::new(&mut bytes), format).unwrap();
        bytes
    }

    #[test]
    fn files_are_named_from_the_repository() {
        let words = |path: &str| path_words(Path::new(path), Path::new("/code/app"));
        assert_eq!(words("/code/app/src/a.rs"), "`src/a.rs`");
        assert_eq!(words("/code/app"), "`/code/app`");
        assert_eq!(words("/Users/me/a shot.zip"), "`/Users/me/a shot.zip`");
    }

    #[test]
    fn an_image_is_what_its_bytes_say() {
        assert_eq!(format_of(b"plain words"), None);
        let png = drawn(image::ImageFormat::Png);
        assert_eq!(format_of(&png), Some(ImageFormat::Png));
        assert_eq!(named("a.png", ImageFormat::Png), "a.png");
        assert_eq!(named("a.JPEG", ImageFormat::Jpeg), "a.JPEG");
        assert_eq!(named("a.png", ImageFormat::Jpeg), "a.jpg");
        assert_eq!(named("v1.2", ImageFormat::Png), "v1.png");
        // Agents get another format of this one.
        assert_eq!(name_for("a [1].tiff", ImageFormat::Tiff, &[]), "a -1-.png");
    }

    #[test]
    fn agents_get_formats_they_can_look_at() {
        let renderer = SvgRenderer::new(Arc::new(()));
        let sent = |format, bytes: Vec<u8>| {
            let picture = Picture::Held {
                name: "shot.png".into(),
                image: Arc::new(Image::from_bytes(format, bytes)),
            };
            picture.to_send(renderer.clone()).unwrap()
        };
        let png = drawn(image::ImageFormat::Png);
        assert_eq!(sent(ImageFormat::Png, png.clone()).bytes, png);
        let turned = sent(ImageFormat::Tiff, drawn(image::ImageFormat::Tiff));
        let red = image::load_from_memory(&turned.bytes).unwrap().into_rgba8();
        assert_eq!(red.dimensions(), (2, 1));
        assert_eq!(red.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn removes_a_reference_with_its_space() {
        assert_eq!(without("see #42 now", 4..7), ("see now".into(), 4));
        assert_eq!(without("#42 now", 0..3), ("now".into(), 0));
        assert_eq!(without("まず#42を", 6..9), ("まずを".into(), 6));
        assert_eq!(without("まず #42 を", 7..10), ("まずを".into(), 6));
    }

    /// A message box with nothing else in the window.
    struct Desk {
        input: Entity<TextareaState>,
        pictures: Entity<Pictures>,
    }

    impl Render for Desk {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let input = Textarea::new(&self.input)
                .on_paste(Pictures::paste(&self.pictures))
                .token(draw_piece);
            Pictures::around(&self.pictures, div().size_full())
                .child(self.pictures.clone())
                .child(input)
        }
    }

    #[gpui_kit::test]
    fn images_are_attached_and_other_files_are_named(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let folder = std::env::temp_dir().join(format!("saihai-images-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (png, words) = (folder.join("a.png"), folder.join("notes.txt"));
        std::fs::write(&png, drawn(image::ImageFormat::Png)).unwrap();
        std::fs::write(&words, "words").unwrap();

        let window = cx.add_window(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx));
            input.update(cx, |input, cx| input.focus(window, cx));
            let pictures = cx.new(|cx| Pictures::new(&input, folder.clone(), cx));
            Desk { input, pictures }
        });
        let desk = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        // The images, and the text with what is one piece in `<>`.
        let now = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            desk.read_with(cx, |desk, cx| {
                let held = desk.pictures.read(cx).held(cx);
                let held: Vec<_> = held.iter().map(|p| p.name().to_string()).collect();
                let input = desk.input.read(cx);
                let mut text = input.value().to_string();
                for piece in input.tokens().iter().rev() {
                    text.insert(piece.range().end, '>');
                    text.insert(piece.range().start, '<');
                }
                (held.join(" "), text)
            })
        };
        let is = |held: &str, text: &str| (held.to_string(), text.to_string());
        let paste = |entry: ClipboardEntry, cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.write_to_clipboard(entry.into()));
            cx.dispatch_action(Paste);
        };
        let shot = || {
            let bytes = drawn(image::ImageFormat::Png);
            ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, bytes))
        };

        cx.simulate_input("途中に");
        paste(shot(), cx);
        cx.simulate_input("を");
        assert_eq!(now(cx), is("image.png", "途中に <[image.png]> を"));
        paste(shot(), cx);
        let two = is(
            "image.png image-2.png",
            "途中に <[image.png]> を <[image-2.png]> ",
        );
        assert_eq!(now(cx), two);

        // Taken off, in either place, and brought back.
        desk.update_in(cx, |desk, window, cx| {
            desk.pictures
                .update(cx, |held, cx| held.remove("image.png", window, cx));
        });
        assert_eq!(now(cx), is("image-2.png", "途中にを <[image-2.png]> "));
        cx.dispatch_action(Undo);
        assert_eq!(now(cx), two);
        desk.update(cx, |desk, cx| {
            desk.input.update(cx, |input, cx| {
                let end = input.value().trim_end().len();
                input.set_selected_range(end..end, cx);
            });
        });
        cx.dispatch_action(Backspace);
        assert_eq!(now(cx), is("image.png", "途中に <[image.png]> を  "));

        let clear = |cx: &mut VisualTestContext| {
            desk.update_in(cx, |desk, window, cx| {
                desk.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                desk.pictures.update(cx, |held, cx| held.clear(cx));
            });
        };
        clear(cx);
        paste(ClipboardEntry::from("https://a.example/b".to_string()), cx);
        cx.simulate_input("x https://b.example ");
        // Only what was pasted: one that is typed is still being written.
        assert_eq!(
            now(cx),
            is("", "<https://a.example/b> x https://b.example ")
        );
        paste(
            ClipboardEntry::from("and http://c.example.".to_string()),
            cx,
        );
        let text = "<https://a.example/b> x https://b.example and <http://c.example>.";
        assert_eq!(now(cx), is("", text));

        clear(cx);
        cx.simulate_keystrokes("shift-enter");
        clear(cx);
        let position = point(px(20.), px(20.));
        let paths = ExternalPaths(vec![png, words].into());
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        // Finder says all the time where they are.
        cx.simulate_event(FileDropEvent::Pending { position });
        cx.simulate_event(FileDropEvent::Submit { position });
        assert_eq!(now(cx), is("a.png", "<[a.png]> `notes.txt` "));
        std::fs::remove_dir_all(folder).unwrap();
    }
}

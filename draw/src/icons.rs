// SPDX-License-Identifier: Apache-2.0
// The icons, drawn for RMDE on a grid of 16 units. `build.rs` includes this
// file to rasterize them. Paths are described in `raster.rs`.

/// The colour of a part: None takes the command's.
type Ink = Option<[u8; 3]>;
/// A part's ink, its stroke width in 1/16 units (0 fills it), and its path.
pub type Part = (Ink, u8, &'static str);

/// Stroke widths: a caption glyph, an ordinary line, a bold one.
const THIN: u8 = 16;
const LINE: u8 = 19;
const BOLD: u8 = 24;

const PAPER: Ink = Some([252, 252, 255]);
const EDGE: Ink = Some([140, 153, 173]);
const RULE: Ink = Some([165, 178, 198]);
const WHITE: Ink = Some([255, 255, 255]);
const BLUE: Ink = Some([49, 109, 239]);
const MINT: Ink = Some([107, 239, 222]);

const PAGE: &str = "M 4.5 1.5 H 9.5 L 13 5 V 13 C 13 13.8 12.3 14.5 11.5 14.5 H 4.5 C 3.7 14.5 3 13.8 3 13 V 3 C 3 2.2 3.7 1.5 4.5 1.5 Z";
const FOLD: &str = "M 9.5 1.5 V 5 H 13";
const TILE: &str = "R 1.5 2 13 12 2.5";

macro_rules! icons {
    ($($(#[$note:meta])* $name:ident [$($part:expr),* $(,)?])*) => {
        /// An icon of the shared set, by its number in the ICON command.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u8)]
        pub enum Icon { $($(#[$note])* $name),* }

        impl Icon {
            pub const ALL: &'static [Icon] = &[$(Icon::$name),*];
        }

        pub const PARTS: &[&[Part]] = &[$(&[$($part),*]),*];
    };
}

icons! {
    // The caption buttons.
    Minimize [(None, THIN, "M 3.5 8.5 H 12.5")]
    Maximize [(None, THIN, "R 3.5 3.5 9 9 1.5")]
    Restore [(None, THIN, "R 2.5 5.5 8 8 1.5"), (None, THIN, "M 5.5 2.5 H 11.5 C 12.6 2.5 13.5 3.4 13.5 4.5 V 10.5")]
    Close [(None, 17, "M 3.75 3.75 L 12.25 12.25 M 12.25 3.75 L 3.75 12.25")]

    // Moving around.
    Back [(None, LINE, "M 13 8 H 3.5 M 7.5 4 L 3.5 8 L 7.5 12")]
    Forward [(None, LINE, "M 3 8 H 12.5 M 8.5 4 L 12.5 8 L 8.5 12")]
    Up [(None, LINE, "M 8 13 V 3.5 M 4 7.5 L 8 3.5 L 12 7.5")]
    Down [(None, LINE, "M 8 3 V 12.5 M 4 8.5 L 8 12.5 L 12 8.5")]
    Refresh [(None, LINE, "M 13 8 C 13 10.76 10.76 13 8 13 C 5.24 13 3 10.76 3 8 C 3 5.24 5.24 3 8 3 C 9.7 3 11.2 3.8 12.2 5.2 M 12.5 2.2 V 5.4 H 9.3")]
    ChevronLeft [(None, LINE, "M 9.75 4.25 L 6 8 L 9.75 11.75")]
    ChevronRight [(None, LINE, "M 6.25 4.25 L 10 8 L 6.25 11.75")]
    ChevronUp [(None, LINE, "M 4.25 9.75 L 8 6 L 11.75 9.75")]
    ChevronDown [(None, LINE, "M 4.25 6.25 L 8 10 L 11.75 6.25")]

    // Commands.
    Plus [(None, LINE, "M 8 3 V 13 M 3 8 H 13")]
    Check [(None, BOLD, "M 3.5 8.5 L 6.5 11.5 L 12.5 4.75")]
    Cut [(None, LINE, "O 4.5 11.5 1.75 O 11.5 11.5 1.75 M 5.6 10.1 L 10.9 2.5 M 10.4 10.1 L 5.1 2.5")]
    Copy [(None, LINE, "R 5.5 5.5 8 8 1.75 M 10.5 5.5 V 4 C 10.5 3.2 9.8 2.5 9 2.5 H 4 C 3.2 2.5 2.5 3.2 2.5 4 V 9 C 2.5 9.8 3.2 10.5 4 10.5 H 5.5")]
    Paste [(None, LINE, "M 5.5 3.5 H 5 C 4.2 3.5 3.5 4.2 3.5 5 V 12 C 3.5 12.8 4.2 13.5 5 13.5 H 11 C 11.8 13.5 12.5 12.8 12.5 12 V 5 C 12.5 4.2 11.8 3.5 11 3.5 H 10.5 R 5.5 2.25 5 2.5 1")]
    Rename [(None, LINE, "M 10.6 2.9 L 13.1 5.4 L 5.5 13 H 3 V 10.5 Z M 8.9 4.6 L 11.4 7.1")]
    Delete [(None, LINE, "M 2.75 4.5 H 13.25 M 6 4.5 V 3.25 C 6 2.8 6.3 2.5 6.75 2.5 H 9.25 C 9.7 2.5 10 2.8 10 3.25 V 4.5 M 4.25 4.5 L 4.8 12.3 C 4.85 13 5.3 13.5 6 13.5 H 10 C 10.7 13.5 11.15 13 11.2 12.3 L 11.75 4.5 M 6.75 7 V 10.75 M 9.25 7 V 10.75")]
    Search [(None, LINE, "O 7 7 4.25 M 10.2 10.2 L 13.4 13.4")]
    More [(None, 0, "O 3.5 8 1.15 O 8 8 1.15 O 12.5 8 1.15")]
    Menu [(None, LINE, "M 2.75 4.5 H 13.25 M 2.75 8.5 H 13.25 M 2.75 12.5 H 13.25")]
    Sort [(None, LINE, "M 5 3 V 12.75 M 2.5 10.25 L 5 12.75 L 7.5 10.25 M 11 13 V 3.25 M 8.5 5.75 L 11 3.25 L 13.5 5.75")]
    NewFolder [(None, LINE, "M 13.5 8 V 6.5 C 13.5 5.7 12.8 5 12 5 H 7.5 L 6 3.5 H 4 C 3.2 3.5 2.5 4.2 2.5 5 V 11.5 C 2.5 12.3 3.2 13 4 13 H 8 M 11.75 9.25 V 14.25 M 9.25 11.75 H 14.25")]
    NewFile [(None, LINE, "M 8 13.5 H 5 C 4.2 13.5 3.5 12.8 3.5 12 V 4 C 3.5 3.2 4.2 2.5 5 2.5 H 9 L 12.5 6 V 7.75 M 9 2.5 V 6 H 12.5 M 11.75 9.25 V 14.25 M 9.25 11.75 H 14.25")]
    OpenFolder [(None, LINE, "M 12.5 7.5 V 6.5 C 12.5 5.7 11.8 5 11 5 H 7.5 L 6 3.5 H 4 C 3.2 3.5 2.5 4.2 2.5 5 V 12.25 L 4.4 7.5 H 14.25 L 12.4 12.2 C 12.2 12.7 11.7 13 11.2 13 H 3.25 C 2.8 13 2.5 12.7 2.5 12.25")]
    Save [(None, LINE, "M 4 2.5 H 10.25 L 13.5 5.75 V 12 C 13.5 12.8 12.8 13.5 12 13.5 H 4 C 3.2 13.5 2.5 12.8 2.5 12 V 4 C 2.5 3.2 3.2 2.5 4 2.5 Z M 5.5 2.75 V 5.5 H 9.5 V 2.75 M 5 13.25 V 9.5 H 11 V 13.25")]
    Undo [(None, LINE, "M 6 3 L 2.75 6.25 L 6 9.5 M 2.75 6.25 H 9.75 C 11.9 6.25 13.25 7.6 13.25 9.6 C 13.25 11.6 11.9 13 9.75 13 H 7")]
    Redo [(None, LINE, "M 10 3 L 13.25 6.25 L 10 9.5 M 13.25 6.25 H 6.25 C 4.1 6.25 2.75 7.6 2.75 9.6 C 2.75 11.6 4.1 13 6.25 13 H 9")]
    Replace [(None, LINE, "M 3 5.25 H 12.75 M 10.25 2.75 L 12.75 5.25 L 10.25 7.75 M 13 10.75 H 3.25 M 5.75 8.25 L 3.25 10.75 L 5.75 13.25")]
    Wrap [(None, LINE, "M 2.5 4 H 13.5 M 2.5 8 H 11 C 12.4 8 13.5 8.9 13.5 10.1 C 13.5 11.4 12.4 12.25 11 12.25 H 7.75 M 9.75 10.25 L 7.75 12.25 L 9.75 14.25 M 2.5 12.25 H 5")]
    Hash [(None, LINE, "M 6.5 2.75 L 5.25 13.25 M 10.75 2.75 L 9.5 13.25 M 3 6 H 13.25 M 2.75 10 H 13")]
    Prompt [(None, LINE, "R 2.5 3 11 10 1.75 M 5 6 L 7 8 L 5 10 M 8.5 10.25 H 11")]
    Eye [(None, LINE, "M 1.75 8 C 3.2 5.2 5.4 3.9 8 3.9 C 10.6 3.9 12.8 5.2 14.25 8 C 12.8 10.8 10.6 12.1 8 12.1 C 5.4 12.1 3.2 10.8 1.75 8 Z O 8 8 2")]
    Download [(None, LINE, "M 8 2.5 V 10 M 4.75 7 L 8 10.25 L 11.25 7 M 2.75 11 V 12 C 2.75 12.8 3.4 13.5 4.25 13.5 H 11.75 C 12.6 13.5 13.25 12.8 13.25 12 V 11")]
    Upload [(None, LINE, "M 8 10.25 V 2.75 M 4.75 5.75 L 8 2.5 L 11.25 5.75 M 2.75 11 V 12 C 2.75 12.8 3.4 13.5 4.25 13.5 H 11.75 C 12.6 13.5 13.25 12.8 13.25 12 V 11")]
    Open [(None, LINE, "M 9 2.75 H 13.25 V 7 M 13 3 L 7.75 8.25 M 6.75 3.5 H 4.5 C 3.7 3.5 3 4.2 3 5 V 11.5 C 3 12.3 3.7 13 4.5 13 H 11 C 11.8 13 12.5 12.3 12.5 11.5 V 9.25")]
    Info [(None, LINE, "O 8 8 5.5 M 8 7.5 V 11"), (None, 0, "O 8 5.2 0.85")]
    Warning [(None, LINE, "M 7.1 3.2 C 7.5 2.5 8.5 2.5 8.9 3.2 L 13.6 11.6 C 14 12.3 13.5 13.1 12.7 13.1 H 3.3 C 2.5 13.1 2 12.3 2.4 11.6 Z M 8 6.25 V 9"), (None, 0, "O 8 11 0.85")]
    Error [(None, LINE, "O 8 8 5.5 M 6 6 L 10 10 M 10 6 L 6 10")]
    Settings [(None, LINE, "M 2.5 5 H 8 M 12 5 H 13.5 O 10 5 1.9 M 2.5 11 H 4 M 8 11 H 13.5 O 6 11 1.9")]
    Pin [(None, LINE, "M 5.75 2.5 H 10.25 M 6.5 2.5 V 6.5 L 4.25 9.25 H 11.75 L 9.5 6.5 V 2.5 M 8 9.25 V 13.75")]
    Lock [(None, LINE, "R 3.5 7 9 6.5 1.5 M 5.5 7 V 5.25 C 5.5 3.7 6.5 2.6 8 2.6 C 9.5 2.6 10.5 3.7 10.5 5.25 V 7")]
    Star [(None, LINE, "M 8 2.6 L 9.55 6.1 L 13.4 6.5 L 10.5 9.05 L 11.35 12.8 L 8 10.8 L 4.65 12.8 L 5.5 9.05 L 2.6 6.5 L 6.45 6.1 Z")]
    Archive [(None, LINE, "R 2.5 3 11 3.25 1 M 3.5 6.25 V 11.5 C 3.5 12.3 4.2 13 5 13 H 11 C 11.8 13 12.5 12.3 12.5 11.5 V 6.25 M 6.5 8.75 H 9.5")]
    Link [(None, LINE, "M 6.3 9.7 L 9.7 6.3 M 7.4 4.7 L 8.6 3.5 C 9.7 2.4 11.4 2.4 12.5 3.5 C 13.6 4.6 13.6 6.3 12.5 7.4 L 11.3 8.6 M 8.6 11.3 L 7.4 12.5 C 6.3 13.6 4.6 13.6 3.5 12.5 C 2.4 11.4 2.4 9.7 3.5 8.6 L 4.7 7.4")]
    Filter [(None, LINE, "M 2.75 3.25 H 13.25 L 9.5 8 V 13 L 6.5 11.5 V 8 Z")]
    Grid [(None, LINE, "R 2.75 2.75 4.25 4.25 1 R 9 2.75 4.25 4.25 1 R 2.75 9 4.25 4.25 1 R 9 9 4.25 4.25 1")]
    List [(None, LINE, "M 6 4 H 13.5 M 6 8 H 13.5 M 6 12 H 13.5"), (None, 0, "O 3.25 4 0.9 O 3.25 8 0.9 O 3.25 12 0.9")]
    Clock [(None, LINE, "O 8 8 5.5 M 8 4.75 V 8 L 10.25 9.5")]
    Bell [(None, LINE, "M 3.75 11.25 C 4.7 10.2 5 9.2 5 7.25 C 5 5.1 6.2 3.75 8 3.75 C 9.8 3.75 11 5.1 11 7.25 C 11 9.2 11.3 10.2 12.25 11.25 Z M 6.75 13.5 H 9.25 M 8 2.5 V 3.75")]
    Power [(None, LINE, "M 8 2.5 V 7.5 M 5 4.1 C 3.7 5 3 6.5 3 8.1 C 3 10.9 5.2 13.1 8 13.1 C 10.8 13.1 13 10.9 13 8.1 C 13 6.5 12.3 5 11 4.1")]
    Disconnect [(None, LINE, "R 2 3 12 8 1.75 M 5.75 13.5 H 10.25 M 8 11 V 13.5 M 6.5 5.5 L 9.5 8.5 M 9.5 5.5 L 6.5 8.5")]
    Pulse [(None, LINE, "M 2 8.5 H 4.75 L 6.5 4 L 9.5 12.25 L 11.25 8.5 H 14")]
    Chip [(None, LINE, "R 4.25 4.25 7.5 7.5 1.5 M 6.5 2.25 V 4.25 M 9.5 2.25 V 4.25 M 6.5 11.75 V 13.75 M 9.5 11.75 V 13.75 M 2.25 6.5 H 4.25 M 2.25 9.5 H 4.25 M 11.75 6.5 H 13.75 M 11.75 9.5 H 13.75")]

    // Places, as lines beside their names.
    Home [(None, LINE, "M 2.5 7.75 L 8 2.75 L 13.5 7.75 M 4 6.75 V 12 C 4 12.6 4.4 13 5 13 H 6.75 V 9.5 H 9.25 V 13 H 11 C 11.6 13 12 12.6 12 12 V 6.75")]
    Desktop [(None, LINE, "R 2 3 12 8 1.75 M 5.75 13.5 H 10.25 M 8 11 V 13.5")]
    Documents [(None, LINE, "M 9 2.5 H 5 C 4.2 2.5 3.5 3.2 3.5 4 V 12 C 3.5 12.8 4.2 13.5 5 13.5 H 11 C 11.8 13.5 12.5 12.8 12.5 12 V 6 Z M 9 2.5 V 6 H 12.5 M 6 8.75 H 10 M 6 11 H 10")]
    Pictures [(None, LINE, "R 2 3 12 10 1.75 O 5.75 6.5 1.1 M 2.5 11.25 L 6.25 8.5 L 8.5 10.25 L 10.75 8 L 13.75 10.75")]
    Music [(None, LINE, "M 6 11.5 V 4 L 12.5 2.75 V 10 O 4.4 11.5 1.6 O 10.9 10 1.6")]
    Videos [(None, LINE, "R 2 3 12 10 1.75 M 6.75 6 V 10 L 10 8 Z")]
    Drive [(None, LINE, "R 2.25 8.25 11.5 4.75 1.5 M 2.75 8.75 L 4.4 4.1 C 4.6 3.4 5 3 5.7 3 H 10.3 C 11 3 11.4 3.4 11.6 4.1 L 13.25 8.75 M 10.75 10.6 H 11.25")]
    Network [(None, LINE, "O 8 8 5.75 M 2.25 8 H 13.75 M 8 2.25 C 6.2 4 5.4 6 5.4 8 C 5.4 10 6.2 12 8 13.75 C 9.8 12 10.6 10 10.6 8 C 10.6 6 9.8 4 8 2.25")]

    // Files and folders, in colour.
    Folder [
        (Some([222, 158, 33]), 0, "M 1.5 4.25 C 1.5 3.4 2.1 2.75 3 2.75 H 5.9 C 6.3 2.75 6.6 2.9 6.9 3.2 L 7.9 4.25 H 13 C 13.9 4.25 14.5 4.9 14.5 5.75 V 8 H 1.5 Z"),
        (Some([255, 203, 82]), 0, "R 1.5 5.75 13 7.75 1.5"),
        (Some([255, 223, 140]), 12, "M 2.75 6.4 H 13.25"),
    ]
    File [(PAPER, 0, PAGE), (EDGE, THIN, PAGE), (EDGE, THIN, FOLD)]
    TextFile [(PAPER, 0, PAGE), (EDGE, THIN, PAGE), (EDGE, THIN, FOLD), (BLUE, THIN, "M 5.5 7.75 H 10.5 M 5.5 9.75 H 10.5 M 5.5 11.75 H 8.75")]
    CodeFile [(PAPER, 0, PAGE), (EDGE, THIN, PAGE), (EDGE, THIN, FOLD), (Some([140, 77, 222]), LINE, "M 6.75 7.5 L 4.9 9.5 L 6.75 11.5 M 9.25 7.5 L 11.1 9.5 L 9.25 11.5")]
    ScriptFile [(Some([41, 49, 66]), 0, TILE), (MINT, LINE, "M 4.5 6 L 6.5 8 L 4.5 10"), (WHITE, LINE, "M 8 10.5 H 11.25")]
    ImageFile [
        (Some([99, 178, 247]), 0, TILE),
        (Some([255, 219, 99]), 0, "O 5.5 5.75 1.5"),
        (Some([57, 154, 107]), 0, "M 1.5 11.5 L 5.9 7.9 L 9 10.5 L 11 8.8 L 14.5 11.6 C 14.5 13 13.4 14 12 14 H 4 C 2.6 14 1.5 13 1.5 11.5 Z"),
    ]
    AudioFile [(PAPER, 0, PAGE), (EDGE, THIN, PAGE), (EDGE, THIN, FOLD), (Some([222, 61, 132]), LINE, "M 7.4 11.6 V 7.6 L 10.4 6.9"), (Some([222, 61, 132]), 0, "O 6.3 11.6 1.5")]
    VideoFile [(Some([90, 81, 206]), 0, TILE), (WHITE, 0, "M 6.4 5.1 V 10.9 L 11 8 Z")]
    ArchiveFile [
        (Some([206, 142, 58]), 0, TILE),
        (Some([165, 105, 33]), 0, "R 6.75 2 2.5 12 0"),
        (Some([255, 231, 181]), THIN, "M 7.4 3.5 H 8.6 M 7.4 5.5 H 8.6 M 7.4 7.5 H 8.6"),
        (Some([255, 231, 181]), 0, "R 6.75 9 2.5 3 0.75"),
    ]
    PdfFile [(PAPER, 0, PAGE), (EDGE, THIN, PAGE), (EDGE, THIN, FOLD), (Some([222, 57, 57]), 0, "R 1.5 7.5 10 4.75 1"), (WHITE, THIN, "M 3.5 9.9 H 9.5")]
    SheetFile [(PAPER, 0, PAGE), (EDGE, THIN, PAGE), (EDGE, THIN, FOLD), (Some([41, 154, 90]), THIN, "M 5.25 7.5 H 10.75 V 12 H 5.25 Z M 5.25 9.75 H 10.75 M 8 7.5 V 12")]
    ProgramFile [(Some([99, 113, 140]), 0, TILE), (WHITE, LINE, "O 8 8 2.4 M 8 3.9 V 5.2 M 8 10.8 V 12.1 M 3.9 8 H 5.2 M 10.8 8 H 12.1")]
    /// A symbolic link's mark, drawn over its target's icon.
    LinkMark [(WHITE, 0, "R 0.5 8.5 7 7 1.75"), (EDGE, 10, "R 0.5 8.5 7 7 1.75"), (BLUE, THIN, "M 2.6 13.4 L 5.4 10.6 M 3.4 10.5 H 5.5 V 12.6")]

    // Applications, in colour.
    Notepad [
        (PAPER, 0, "R 2.5 1.75 11 12.75 2"),
        (BLUE, 0, "M 2.5 5.25 V 3.75 C 2.5 2.6 3.4 1.75 4.5 1.75 H 11.5 C 12.6 1.75 13.5 2.6 13.5 3.75 V 5.25 Z"),
        (EDGE, THIN, "R 2.5 1.75 11 12.75 2"),
        (RULE, THIN, "M 5 7.75 H 11 M 5 9.75 H 11 M 5 11.75 H 8.75"),
    ]
    Terminal [(Some([33, 40, 57]), 0, TILE), (Some([99, 113, 140]), 12, TILE), (MINT, LINE, "M 4.4 5.75 L 6.65 8 L 4.4 10.25"), (WHITE, LINE, "M 8.1 10.5 H 11.4")]
    Browser [(Some([41, 130, 239]), 0, "O 8 8 6.5"), (WHITE, THIN, "M 1.75 8 H 14.25 M 8 1.75 C 6 3.8 5.2 5.9 5.2 8 C 5.2 10.1 6 12.2 8 14.25 C 10 12.2 10.8 10.1 10.8 8 C 10.8 5.9 10 3.8 8 1.75")]
    Code [(Some([107, 77, 222]), 0, TILE), (WHITE, LINE, "M 6 5.5 L 3.6 8 L 6 10.5 M 10 5.5 L 12.4 8 L 10 10.5 M 8.9 4.6 L 7.1 11.4")]
    Office [(Some([33, 154, 107]), 0, TILE), (WHITE, LINE, "M 4.75 5.5 H 11.25 M 4.75 8 H 11.25 M 4.75 10.5 H 8.5")]
    Picture [
        (Some([99, 178, 247]), 0, TILE),
        (Some([255, 219, 99]), 0, "O 5.5 5.75 1.5"),
        (Some([57, 154, 107]), 0, "M 1.5 11.5 L 5.9 7.9 L 9 10.5 L 11 8.8 L 14.5 11.6 C 14.5 13 13.4 14 12 14 H 4 C 2.6 14 1.5 13 1.5 11.5 Z"),
    ]
    Media [(Some([239, 89, 66]), 0, TILE), (WHITE, 0, "M 6.4 5.1 V 10.9 L 11 8 Z")]
    Options [(Some([82, 97, 123]), 0, TILE), (WHITE, LINE, "M 4 5.75 H 7.25 M 10.75 5.75 H 12 O 9 5.75 1.5 M 4 10.25 H 5.25 M 8.75 10.25 H 12 O 7 10.25 1.5")]
    Monitor [(Some([33, 40, 57]), 0, TILE), (Some([99, 113, 140]), 12, TILE), (Some([90, 219, 132]), LINE, "M 3.5 8.5 H 5.4 L 6.9 5 L 9.3 11 L 10.6 8.5 H 12.5")]
    App [
        (PAPER, 0, TILE),
        (BLUE, 0, "M 1.5 5.75 V 4.5 C 1.5 3.1 2.6 2 4 2 H 12 C 13.4 2 14.5 3.1 14.5 4.5 V 5.75 Z"),
        (EDGE, THIN, TILE),
    ]
    /// RMDE's mark: R and M above D and a mint E.
    Mark [
        (WHITE, 23, "M 1.75 7 V 1.75 H 4.4 C 5.5 1.75 6.2 2.4 6.2 3.35 C 6.2 4.3 5.5 4.95 4.4 4.95 H 1.75 M 4.2 5 L 6.25 7 M 9.5 7 V 1.75 L 11.9 4.6 L 14.3 1.75 V 7 M 1.75 9 H 3.4 C 5.2 9 6.3 10.05 6.3 11.65 C 6.3 13.2 5.2 14.25 3.4 14.25 H 1.75 Z"),
        (MINT, 23, "M 14.3 9 H 9.5 V 14.25 H 14.3 M 9.5 11.6 H 13.5"),
    ]
}

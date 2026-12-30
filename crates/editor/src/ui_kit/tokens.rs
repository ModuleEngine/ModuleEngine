//! Shared appearance values; the editor's existing geometry is explicitly retained.
use eframe::egui::Color32;

// Islands Dark: docs/editor-ui-islands-tokens.json. Colour values follow
// JetBrains Islands Dark (intellij-community, Apache-2.0); no theme assets copied.
pub const FRAME: Color32 = Color32::from_rgb(0x26, 0x28, 0x2C);
pub const PANEL: Color32 = Color32::from_rgb(0x19, 0x1A, 0x1C);
pub const RAISED: Color32 = Color32::from_rgb(0x21, 0x23, 0x26);
pub const CANVAS: Color32 = Color32::from_rgb(0x14, 0x15, 0x16);
pub const HAIRLINE: Color32 = Color32::from_rgb(0x2B, 0x2D, 0x32);
pub const CONTROL_BORDER: Color32 = Color32::from_rgb(0x40, 0x43, 0x4A);
pub const SELECTION: Color32 = Color32::from_rgb(0x33, 0x35, 0x3B);
pub const ACCENT: Color32 = Color32::from_rgb(0x38, 0x71, 0xE1);
pub const ON_ACCENT: Color32 = Color32::WHITE;
pub const TEXT: Color32 = Color32::from_rgb(0xD1, 0xD3, 0xD9);
pub const SECONDARY: Color32 = Color32::from_rgb(0x9F, 0xA2, 0xA8);
pub const DISABLED: Color32 = Color32::from_rgb(0x4C, 0x4F, 0x56);
pub const LINK: Color32 = Color32::from_rgb(0x71, 0xA1, 0xFE);
// The primary accent has insufficient contrast on SELECTION. Reuse the
// lighter blue token for neutral-surface focus and meaningful selection marks.
pub const FOCUS: Color32 = LINK;
pub const WARNING: Color32 = Color32::from_rgb(0xD5, 0x96, 0x37);
pub const ERROR: Color32 = Color32::from_rgb(0xF5, 0x7E, 0x84);
pub const SUCCESS: Color32 = Color32::from_rgb(0x6D, 0xB0, 0x83);
pub const CONTROL_RADIUS: u8 = 6;
pub const DIALOG_RADIUS: u8 = 12;
pub const DIALOG_WIDTH: f32 = 380.;
pub const DIALOG_TITLE_HEIGHT: f32 = 38.;
pub const DIALOG_BUTTON_PADDING_TOP: i8 = 8;
pub const DIALOG_BUTTON_PADDING_BOTTOM: i8 = 12;
pub const BLOCK_GAP: f32 = 8.;
pub const BUTTON_HEIGHT: f32 = 26.;
pub const BUTTON_PADDING_X: f32 = 10.;
pub const DEFAULT_BODY_SIZE: f32 = 14.;
pub const SMALL_TEXT_SIZE: f32 = 12.;
pub const HEADING_TEXT_SIZE: f32 = 20.;
pub const CODE_TEXT_SIZE: f32 = 13.;
pub const SECTION_STRIP_HEIGHT: f32 = 26.;
pub const SECTION_STRIP_PADDING_X: f32 = 8.;
pub const SELECTION_MARKER_WIDTH: f32 = 3.;
pub const BADGE_HEIGHT: f32 = 16.;
pub const BADGE_RADIUS: u8 = 9;
pub const BADGE_PADDING_X: i8 = 7;
pub const DIALOG_BODY_PADDING: i8 = 14;
pub const DIALOG_SHADOW_OFFSET: [i8; 2] = [0, 12];
pub const DIALOG_SHADOW_BLUR: u8 = 40;
pub const DIALOG_SHADOW_ALPHA: u8 = 170;
pub const FOCUS_INSET: f32 = 2.;
pub const FOCUS_WIDTH: f32 = 2.;
pub const ICON_SIZE: f32 = 14.;
pub const FOLDER_TILE_ICON_SIZE: f32 = 30.;
pub const ICON_VIEWBOX: f32 = 16.;
pub const ICON_STROKE: f32 = 1.2;
pub const ICON_OBJECT: Color32 = Color32::from_rgb(0xE4, 0xAD, 0x5F);
pub const ICON_FOLDER: Color32 = LINK;
pub const ICON_MODULE: Color32 = SUCCESS;
pub const ICON_COMPONENT: Color32 = Color32::from_rgb(0xB4, 0x8A, 0xE0);
pub const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(0xE0, 0x6C, 0x6C),
    Color32::from_rgb(0x7C, 0xC4, 0x7C),
    Color32::from_rgb(0x6C, 0xA6, 0xE0),
];
pub const FRAME_PADDING: i8 = 5;
pub const ISLAND_RADIUS: u8 = 12;
pub const ISLAND_GAP: f32 = 5.;
pub const PANE_BODY_INSET: f32 = 6.;
pub const PANE_HEADER_PADDING_X: f32 = 10.;
pub const PANE_HEADER_ACTION_SIZE: f32 = 22.;
pub const LIST_ROW_HEIGHT: f32 = 26.;
pub const LIST_ROW_SIDE_MARGIN: f32 = 2.;
pub const FORM_LABEL_WIDTH: f32 = 92.;
pub const FIELD_HEIGHT: f32 = 24.;
pub const SECTION_BODY_PADDING_X: i8 = 10;
pub const SECTION_BODY_PADDING_Y: i8 = 8;
pub const ASSETS_FOLDERS_WIDTH: f32 = 190.;
pub const ASSETS_DETAILS_WIDTH: f32 = 220.;
pub const CAPABILITIES_WIDTH: f32 = 360.;
pub const COMPACT_HOST_WIDTH: f32 = 800.;
pub const COMPACT_HOST_HEIGHT: f32 = 400.;
pub const GRAPH_SPLIT_MIN_WIDTH: f32 = 700.;
pub const NODE_INSPECTOR_FRACTION: f32 = 0.28;
pub const NODE_INSPECTOR_MIN_WIDTH: f32 = 240.;
pub const NODE_INSPECTOR_MAX_WIDTH: f32 = 360.;
pub const GRAPH_NODE_HEADER: f32 = 24.;
pub const GRAPH_NODE_RADIUS: u8 = 4;
pub const GRAPH_GRID_STEP: f32 = 20.;
pub const GRAPH_GRID: Color32 = Color32::from_rgb(0x2E, 0x30, 0x35);
pub const GRAPH_WIRE: Color32 = Color32::from_rgb(0xE8, 0xA9, 0x3A);
pub const GRAPH_NODE_IO: Color32 = Color32::from_rgb(0x1F, 0x5A, 0x52);
pub const GRAPH_NODE_PASS: Color32 = Color32::from_rgb(0x6D, 0x50, 0x18);
pub const TOP_ROW_HEIGHT: f32 = 32.;
pub const TOP_ROW_PADDING_X: i8 = 6;
pub const TOP_ROW_GAP: f32 = 8.;
pub const MENU_PADDING_X: f32 = 4.;
pub const WORKSPACE_GROUP_MAX_WIDTH: f32 = 240.;
pub const WORKSPACE_GROUP_MIN_WIDTH: f32 = 96.;
pub const WORKSPACE_TAB_HEIGHT: f32 = 24.;
pub const PROJECT_TITLE_MIN_WIDTH: f32 = 64.;
pub const PROJECT_TITLE_MAX_WIDTH: f32 = 320.;
pub const STATUS_BAR_HEIGHT: f32 = 20.;
pub const STATUS_BAR_PADDING_X: i8 = 10;
pub const SEPARATOR_WIDTH: f32 = 1.;
pub const SEPARATOR_HEIGHT: f32 = 18.;
pub const BADGE_OK_BG: Color32 = Color32::from_rgb(0x2A, 0x6E, 0x47);
pub const BADGE_OK_TEXT: Color32 = Color32::from_rgb(0xCD, 0xE5, 0xD1);
pub const BADGE_WARN_BG: Color32 = Color32::from_rgb(0x69, 0x48, 0x20);
pub const BADGE_WARN_TEXT: Color32 = Color32::from_rgb(0xFA, 0xDB, 0xB3);

// Shared dense chrome metrics. Keep these local to shell, Area chrome and
// Scene overlays; ordinary forms and popup/menu rows retain their own spacing.
// Non-island overlays retain their established local geometry.
pub const CHROME_GAP: f32 = 2.;
pub const CHROME_PAD: i8 = 1;
pub const COMPACT_CONTROL_SIZE: f32 = 28.;
pub const AREA_HEADER_HEIGHT: f32 = COMPACT_CONTROL_SIZE + 2. * CHROME_PAD as f32;
pub const SCENE_TOOL_SIZE: f32 = 32.;
pub const SCENE_GROUP_HEIGHT: f32 = SCENE_TOOL_SIZE + 2. * CHROME_PAD as f32;
pub const SCENE_SPEED_WIDTH: f32 = 96.;

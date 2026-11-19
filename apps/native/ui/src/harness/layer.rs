//! Reading a window's frame from its own Metal layer, so a capture needs
//! nothing composited: it works with the session locked, the display asleep
//! or the window never shown, where the window server has no image to give.
//!
//! This leans on GPUI 0.2.2 internals (see MAINTENANCE.md): the view's layer
//! is the `CAMetalLayer` GPUI renders into, and `displayLayer:` makes GPUI
//! draw a frame synchronously. Newer GPUI has `Window::render_to_image`.

use autopilot_shared::window_capture::bgra_to_rgba;
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use objc::{class, msg_send, sel, sel_impl};
use std::collections::HashMap;
use std::sync::{Mutex, Once};

extern "C" {
    fn object_setClass(object: *mut Object, class: *const Class) -> *const Class;
}

/// For each armed layer, the texture of the last drawable it handed GPUI
/// (retained), as addresses.
static LAST_TEXTURE: Mutex<Option<HashMap<usize, usize>>> = Mutex::new(None);

const RECORDING_CLASS: &str = "AutopilotRecordingMetalLayer";

extern "C" fn next_drawable(this: &Object, _: Sel) -> *mut Object {
    unsafe {
        let drawable: *mut Object = msg_send![super(this, class!(CAMetalLayer)), nextDrawable];
        if drawable.is_null() {
            return drawable;
        }
        let texture: *mut Object = msg_send![drawable, texture];
        let _: *mut Object = msg_send![texture, retain];
        let previous = LAST_TEXTURE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(this as *const Object as usize, texture as usize);
        if let Some(previous) = previous {
            let _: () = msg_send![previous as *mut Object, release];
        }
        drawable
    }
}

fn recording_class() -> Result<&'static Class, String> {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        if let Some(mut decl) = ClassDecl::new(RECORDING_CLASS, class!(CAMetalLayer)) {
            unsafe {
                decl.add_method(
                    sel!(nextDrawable),
                    next_drawable as extern "C" fn(&Object, Sel) -> *mut Object,
                );
            }
            decl.register();
        }
    });
    Class::get(RECORDING_CLASS).ok_or_else(|| "could not register the recording layer".to_owned())
}

fn layer_of(view: usize) -> Result<*mut Object, String> {
    let layer: *mut Object = unsafe { msg_send![view as *mut Object, layer] };
    if layer.is_null() {
        return Err("the window's view has no layer".to_owned());
    }
    let is_metal: BOOL = unsafe { msg_send![layer, isKindOfClass: class!(CAMetalLayer)] };
    if is_metal == NO {
        return Err("the window's layer is not a CAMetalLayer".to_owned());
    }
    Ok(layer)
}

/// Make the layer's drawables readable and record each one GPUI draws into.
/// Only frames drawn afterwards can be read. Safe to repeat.
pub fn arm(view: usize) -> Result<(), String> {
    let layer = layer_of(view)?;
    let class = recording_class()?;
    unsafe {
        // A framebuffer-only drawable cannot be the source of a blit.
        let _: () = msg_send![layer, setFramebufferOnly: NO];
        // GPUI turns the timeout off; with it on, a layer that is handed no
        // drawable fails the frame after a second instead of hanging.
        let _: () = msg_send![layer, setAllowsNextDrawableTimeout: YES];
        let recording: BOOL = msg_send![layer, isKindOfClass: class];
        if recording == NO {
            object_setClass(layer, class);
        }
    }
    Ok(())
}

/// Have GPUI draw and present one frame now, with no display link (which
/// does not run for a window macOS is not showing). Must run on the main
/// thread outside any GPUI update, since GPUI's frame callback re-enters the
/// window, and after `Window::refresh`, since a clean window is not redrawn.
pub fn draw_frame(view: usize) -> Result<(), String> {
    let layer = layer_of(view)?;
    unsafe {
        let _: () = msg_send![view as *mut Object, displayLayer: layer];
    }
    Ok(())
}

/// The last frame GPUI drew into the armed layer, as RGBA.
pub fn read(view: usize) -> Result<image::RgbaImage, String> {
    use metal::foreign_types::ForeignTypeRef;
    use metal::{MTLOrigin, MTLRegion, MTLSize, MTLStorageMode};

    let layer = layer_of(view)?;
    let raw = LAST_TEXTURE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(|textures| textures.get(&(layer as usize)).copied())
        .ok_or("GPUI drew no frame: the layer handed out no drawable")?;
    let texture = unsafe { metal::TextureRef::from_ptr(raw as *mut metal::MTLTexture) };
    if texture.framebuffer_only() {
        return Err("the frame was drawn before its layer was made readable".to_owned());
    }
    let (width, height) = (texture.width(), texture.height());
    if width == 0 || height == 0 {
        return Err("the frame is empty".to_owned());
    }
    let device = texture.device();
    let descriptor = metal::TextureDescriptor::new();
    descriptor.set_width(width);
    descriptor.set_height(height);
    descriptor.set_pixel_format(texture.pixel_format());
    descriptor.set_storage_mode(MTLStorageMode::Managed);
    let copy = device.new_texture(&descriptor);
    let queue = device.new_command_queue();
    let commands = queue.new_command_buffer();
    let blit = commands.new_blit_command_encoder();
    let origin = MTLOrigin { x: 0, y: 0, z: 0 };
    let size = MTLSize {
        width,
        height,
        depth: 1,
    };
    blit.copy_from_texture(texture, 0, 0, origin, size, &copy, 0, 0, origin);
    blit.synchronize_resource(&copy);
    blit.end_encoding();
    commands.commit();
    commands.wait_until_completed();

    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    copy.get_bytes(
        pixels.as_mut_ptr().cast(),
        stride as u64,
        MTLRegion { origin, size },
        0,
    );
    bgra_to_rgba(&mut pixels);
    image::RgbaImage::from_raw(width as u32, height as u32, pixels)
        .ok_or_else(|| "the frame had the wrong size".to_owned())
}

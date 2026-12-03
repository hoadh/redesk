//! DesktopSize (-223) and ExtendedDesktopSize (-308). No pixels: the session resizes the
//! framebuffer and the sink. Sizes are validated against the caps here so a hostile server cannot
//! make the session allocate a canvas above `Limits`.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use tokio::io::AsyncRead;

use super::{RectHeader, RectOutcome, Screen};
use crate::error::{Result, VncError};
use crate::limits::Limits;
use crate::wire::WireReader;

fn check_size(width: u16, height: u16, limits: &Limits) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(VncError::protocol("desktop size has a zero side"));
    }
    if u32::from(width) > limits.max_fb_width || u32::from(height) > limits.max_fb_height {
        return Err(VncError::limit(format!(
            "desktop {width}x{height} above cap {}x{}",
            limits.max_fb_width, limits.max_fb_height
        )));
    }
    Ok(())
}

pub fn desktop_size(header: RectHeader, limits: &Limits) -> Result<RectOutcome> {
    check_size(header.width, header.height, limits)?;
    Ok(RectOutcome::DesktopSize {
        width: header.width,
        height: header.height,
    })
}

/// Screen count is a `u8`, so at most 255 x 16 bytes are read: no extra cap needed.
pub async fn extended_desktop_size<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    header: RectHeader,
    limits: &Limits,
) -> Result<RectOutcome> {
    let count = r.u8().await?;
    r.skip(3).await?;
    let mut screens = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        screens.push(Screen {
            id: r.u32().await?,
            x: r.u16().await?,
            y: r.u16().await?,
            width: r.u16().await?,
            height: r.u16().await?,
            flags: r.u32().await?,
        });
    }
    // status != 0 is an error answer to our SetDesktopSize; its size fields are not a new size.
    if header.y == 0 {
        check_size(header.width, header.height, limits)?;
    }
    Ok(RectOutcome::ExtendedDesktopSize {
        reason: header.x,
        status: header.y,
        width: header.width,
        height: header.height,
        screens,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::encodings::ids;

    fn header(x: u16, y: u16, w: u16, h: u16, enc: i32) -> RectHeader {
        RectHeader {
            x,
            y,
            width: w,
            height: h,
            encoding: enc,
        }
    }

    #[test]
    fn desktop_size_checks_caps() {
        let l = Limits::default();
        let ok = desktop_size(header(0, 0, 1920, 1080, ids::DESKTOP_SIZE), &l).unwrap();
        assert_eq!(
            ok,
            RectOutcome::DesktopSize {
                width: 1920,
                height: 1080
            }
        );
        assert!(matches!(
            desktop_size(header(0, 0, 9000, 10, ids::DESKTOP_SIZE), &l),
            Err(VncError::Limit(_))
        ));
        assert!(desktop_size(header(0, 0, 0, 10, ids::DESKTOP_SIZE), &l).is_err());
    }

    fn screen_bytes(id: u32, x: u16, y: u16, w: u16, h: u16, flags: u32) -> Vec<u8> {
        let mut v = id.to_be_bytes().to_vec();
        for n in [x, y, w, h] {
            v.extend(n.to_be_bytes());
        }
        v.extend(flags.to_be_bytes());
        v
    }

    #[tokio::test]
    async fn parses_screens() {
        let mut data = vec![2, 0, 0, 0];
        data.extend(screen_bytes(1, 0, 0, 800, 600, 0));
        data.extend(screen_bytes(2, 800, 0, 640, 480, 7));
        let mut r = WireReader::new(&data[..]);
        let h = header(1, 0, 1440, 600, ids::EXTENDED_DESKTOP_SIZE);
        let out = extended_desktop_size(&mut r, h, &Limits::default())
            .await
            .unwrap();
        let RectOutcome::ExtendedDesktopSize {
            reason,
            status,
            width,
            height,
            screens,
        } = out
        else {
            panic!()
        };
        assert_eq!((reason, status, width, height), (1, 0, 1440, 600));
        assert_eq!(screens.len(), 2);
        assert_eq!(
            screens[1],
            Screen {
                id: 2,
                x: 800,
                y: 0,
                width: 640,
                height: 480,
                flags: 7
            }
        );
    }

    #[tokio::test]
    async fn error_status_skips_size_validation_but_bad_ok_size_fails() {
        let data = [0u8, 0, 0, 0];
        let l = Limits::default();
        let mut r = WireReader::new(&data[..]);
        let h = header(1, 3, 0, 0, ids::EXTENDED_DESKTOP_SIZE);
        assert!(extended_desktop_size(&mut r, h, &l).await.is_ok());
        let mut r = WireReader::new(&data[..]);
        let h = header(0, 0, 0, 0, ids::EXTENDED_DESKTOP_SIZE);
        assert!(extended_desktop_size(&mut r, h, &l).await.is_err());
        let mut r = WireReader::new(&data[..]);
        let h = header(0, 0, 20000, 10, ids::EXTENDED_DESKTOP_SIZE);
        assert!(matches!(
            extended_desktop_size(&mut r, h, &l).await,
            Err(VncError::Limit(_))
        ));
    }

    #[tokio::test]
    async fn truncated_screen_list_is_an_error() {
        let mut data = vec![255, 0, 0, 0];
        data.extend(screen_bytes(1, 0, 0, 800, 600, 0));
        let mut r = WireReader::new(&data[..]);
        let h = header(0, 0, 800, 600, ids::EXTENDED_DESKTOP_SIZE);
        assert!(
            extended_desktop_size(&mut r, h, &Limits::default())
                .await
                .is_err()
        );
    }
}

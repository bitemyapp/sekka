//! Brand icons for model providers (Local, OpenAI, Anthropic, Google Antigravity).
use std::sync::OnceLock;

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::kurbo::{Affine, BezPath, Point, Rect, Shape};
use aizome_kit::sidestep_ui::{Color, RadialGradient};
use tasuke_models::CloudProvider;

use crate::app::Msg;

const OPENAI_SVG: &str = "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z";

const CLAUDE_SVG: &str = "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z";

const ANTIGRAVITY_SVG: &str = "M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z";

fn openai_path() -> &'static BezPath {
    static PATH: OnceLock<BezPath> = OnceLock::new();
    PATH.get_or_init(|| BezPath::from_svg(OPENAI_SVG).expect("valid OpenAI SVG path"))
}

fn claude_path() -> &'static BezPath {
    static PATH: OnceLock<BezPath> = OnceLock::new();
    PATH.get_or_init(|| BezPath::from_svg(CLAUDE_SVG).expect("valid Claude SVG path"))
}

fn antigravity_path() -> &'static BezPath {
    static PATH: OnceLock<BezPath> = OnceLock::new();
    PATH.get_or_init(|| BezPath::from_svg(ANTIGRAVITY_SVG).expect("valid Antigravity SVG path"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Brand {
    Local,
    Fleet,
    OpenAi,
    Anthropic,
    Google,
    OpenCode,
}

impl Brand {
    pub fn from_provider(provider: Option<CloudProvider>) -> Self {
        match provider {
            None => Self::Local,
            Some(CloudProvider::OpenAi) => Self::OpenAi,
            Some(CloudProvider::Anthropic) => Self::Anthropic,
            Some(CloudProvider::Google) => Self::Google,
        }
    }

    pub fn from_choice(choice: Option<&crate::app::ModelChoice>) -> Self {
        match choice {
            Some(crate::app::ModelChoice::Peer { .. }) => Self::Fleet,
            Some(crate::app::ModelChoice::Cloud(r)) => Self::from_provider(Some(r.provider)),
            Some(crate::app::ModelChoice::Local(_)) | None => Self::Local,
        }
    }

    pub fn from_picker(pp: crate::app::PickerProvider) -> Self {
        match pp {
            crate::app::PickerProvider::Local => Self::Local,
            crate::app::PickerProvider::Fleet => Self::Fleet,
            other => Self::from_provider(other.cloud()),
        }
    }
}

pub(crate) fn brand_icon(brand: Brand, size: f64, dimmed: bool) -> Element<Msg> {
    if brand == Brand::Local {
        return icon(Icon::Cpu).size(size).role(if dimmed { Role::Text3 } else { Role::Text2 }).into();
    }
    if brand == Brand::Fleet {
        return icon(Icon::Server).size(size).role(if dimmed { Role::Text3 } else { Role::Accent }).into();
    }
    let alpha = if dimmed { 0.78 } else { 1.0 };
    canvas((brand, dimmed), move |canvas, rect, &(brand, _dimmed), theme| match brand {
        Brand::Local | Brand::Fleet => {}
        Brand::OpenAi => draw_openai(canvas, rect, theme.text().with_alpha(alpha)),
        Brand::Anthropic => draw_anthropic(canvas, rect, alpha),
        Brand::Google => draw_antigravity(canvas, rect, alpha),
        Brand::OpenCode => draw_opencode(canvas, rect, theme.text().with_alpha(alpha)),
    })
    .width(size)
    .height(size)
    .into()
}

/// Compact brand mark for list rows and footers; uses monochrome `OnSelection`
/// when `on_selection` is set so colored logos stay legible on selection fills.
pub(crate) fn brand_icon_inline(brand: Brand, size: f64, on_selection: bool) -> Element<Msg> {
    if brand == Brand::Local {
        return icon(Icon::Cpu).size(size).role(if on_selection { Role::OnSelection } else { Role::Text3 }).into();
    }
    if brand == Brand::Fleet {
        return icon(Icon::Server).size(size).role(if on_selection { Role::OnSelection } else { Role::Accent }).into();
    }
    canvas((brand, on_selection), move |canvas, rect, &(brand, on_selection), theme| {
        if on_selection {
            let fg = theme.role(Role::OnSelection);
            match brand {
                Brand::Local | Brand::Fleet => {}
                Brand::OpenAi => draw_openai(canvas, rect, fg),
                Brand::Anthropic => {
                    let fitted = fit_path(claude_path(), rect, 0.08);
                    canvas.fill(&fitted, fg);
                }
                Brand::Google => {
                    let fitted = fit_path(antigravity_path(), rect, 0.08);
                    canvas.fill(&fitted, fg);
                }
                Brand::OpenCode => draw_opencode(canvas, rect, fg),
            }
        } else {
            match brand {
                Brand::Local | Brand::Fleet => {}
                Brand::OpenAi => draw_openai(canvas, rect, theme.role(Role::Text2)),
                Brand::Anthropic => draw_anthropic(canvas, rect, 0.92),
                Brand::Google => draw_antigravity(canvas, rect, 0.95),
                Brand::OpenCode => draw_opencode(canvas, rect, theme.role(Role::Text2)),
            }
        }
    })
    .width(size)
    .height(size)
    .into()
}

fn fit_path(src: &BezPath, rect: Rect, pad_frac: f64) -> BezPath {
    let bb = src.bounding_box();
    let bw = bb.width().max(1e-6);
    let bh = bb.height().max(1e-6);
    let inset = (1.0 - 2.0 * pad_frac).max(0.1);
    let s = ((rect.width() * inset) / bw).min((rect.height() * inset) / bh);
    let tx = rect.x0 + (rect.width() - bw * s) * 0.5 - bb.x0 * s;
    let ty = rect.y0 + (rect.height() - bh * s) * 0.5 - bb.y0 * s;
    let mut fitted = src.clone();
    fitted.apply_affine(Affine::translate((tx, ty)) * Affine::scale(s));
    fitted
}

fn draw_openai(canvas: &mut aizome_kit::sidestep_ui::Canvas, rect: Rect, color: Color) {
    let fitted = fit_path(openai_path(), rect, 0.08);
    canvas.fill_even_odd(&fitted, color);
}

fn draw_anthropic(canvas: &mut aizome_kit::sidestep_ui::Canvas, rect: Rect, alpha: f32) {
    let fitted = fit_path(claude_path(), rect, 0.08);
    canvas.fill(&fitted, Color::rgba8(0xD9, 0x77, 0x57, 255).with_alpha(alpha));
}

fn draw_antigravity(canvas: &mut aizome_kit::sidestep_ui::Canvas, rect: Rect, alpha: f32) {
    let fitted = fit_path(antigravity_path(), rect, 0.08);
    let bbox = fitted.bounding_box();
    let bx0 = bbox.x0;
    let by0 = bbox.y0;
    let bw = bbox.width().max(1.0);
    let bh = bbox.height().max(1.0);
    let s = bw.max(bh);

    canvas.saved(|c| {
        c.clip(&fitted);
        c.fill(&bbox, Color::rgba8(0x3B, 0x82, 0xF6, 255).with_alpha(alpha));

        let glow = |center: Point, radius: f64, rgb: (u8, u8, u8), mid_frac: f32, top_alpha: f32| {
            let (r, g, b) = rgb;
            RadialGradient {
                start_center: center,
                start_radius: 0.0,
                center,
                radius,
                stops: vec![
                    (0.0, Color::rgba8(r, g, b, 255).with_alpha(top_alpha * alpha)),
                    (0.55, Color::rgba8(r, g, b, 255).with_alpha(mid_frac * alpha)),
                    (1.0, Color::rgba8(r, g, b, 0)),
                ],
            }
        };

        c.fill(
            &bbox,
            glow(Point::new(bx0 + bw * 0.24, by0 + bh * 0.44), s * 0.50, (0x34, 0xA8, 0x53), 0.45, 0.95),
        );
        c.fill(
            &bbox,
            glow(Point::new(bx0 + bw * 0.44, by0 + bh * 0.14), s * 0.45, (0xFB, 0xBC, 0x05), 0.48, 0.98),
        );
        c.fill(
            &bbox,
            glow(Point::new(bx0 + bw * 0.68, by0 + bh * 0.25), s * 0.40, (0xEA, 0x43, 0x35), 0.38, 0.92),
        );
    });
}

fn draw_opencode(canvas: &mut aizome_kit::sidestep_ui::Canvas, rect: Rect, color: Color) {
    // Minimal nested-square OpenCode glyph: crisp outer frame + inner lower-center block.
    let s = rect.width().min(rect.height());
    let x0 = rect.x0 + (rect.width() - s) * 0.5;
    let y0 = rect.y0 + (rect.height() - s) * 0.5;
    let pad = (s * 0.12).max(1.0);
    let t = (s * 0.15).max(1.5);
    let ox0 = x0 + pad;
    let oy0 = y0 + pad;
    let ox1 = x0 + s - pad;
    let oy1 = y0 + s - pad;
    canvas.fill_rect(Rect::new(ox0, oy0, ox1, oy0 + t), color);
    canvas.fill_rect(Rect::new(ox0, oy1 - t, ox1, oy1), color);
    canvas.fill_rect(Rect::new(ox0, oy0, ox0 + t, oy1), color);
    canvas.fill_rect(Rect::new(ox1 - t, oy0, ox1, oy1), color);
    let inner = (s * 0.24).max(2.0);
    let ix0 = x0 + (s - inner) * 0.5;
    let iy0 = oy1 - t - inner - (s * 0.08).max(1.0);
    canvas.fill_rect(Rect::new(ix0, iy0, ix0 + inner, iy0 + inner), color.with_alpha(0.65));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_brand_svg_paths_parse_cleanly() {
        for path in [openai_path(), claude_path(), antigravity_path()] {
            let bb = path.bounding_box();
            assert!(!path.elements().is_empty());
            assert!(bb.width() > 10.0 && bb.height() > 10.0, "unexpected bbox {bb:?}");
        }
    }
}

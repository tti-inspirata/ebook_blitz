use blitz_dom::util::ToColorColor as _;
use style::color::AbsoluteColor;
pub(crate) use style::computed_values::filter::single_value::T as StyloFilter;

use anyrender::filters::{Filter, FilterEffect};
use kurbo::Rect;
use peniko::{BlendMode, Color, Compose, Mix};

pub(crate) fn convert_filters(filters: &[StyloFilter], bounds: Rect) -> Option<Filter> {
    if filters.is_empty() {
        return None;
    }

    Some(Filter::linear_list(
        filters.iter().filter_map(convert_single_filter),
        bounds,
    ))
}

pub(crate) fn convert_single_filter(filter: &StyloFilter) -> Option<FilterEffect> {
    Some(match filter {
        StyloFilter::Blur(radius) => FilterEffect::blur(radius.px()),
        StyloFilter::Brightness(amount) => FilterEffect::brightness(amount.0),
        StyloFilter::Contrast(amount) => FilterEffect::contrast(amount.0),
        StyloFilter::Grayscale(amount) => FilterEffect::grayscale(amount.0),
        StyloFilter::HueRotate(angle) => FilterEffect::hue_rotate(angle.radians()),
        StyloFilter::Invert(amount) => FilterEffect::invert(amount.0),
        StyloFilter::Opacity(amount) => FilterEffect::opacity(amount.0),
        StyloFilter::Saturate(amount) => FilterEffect::saturate(amount.0),
        StyloFilter::Sepia(amount) => FilterEffect::sepia(amount.0),
        StyloFilter::DropShadow(shadow) => FilterEffect::drop_shadow(
            shadow.horizontal.px(),
            shadow.vertical.px(),
            shadow.blur.px(),
            // TODO: pass in correct currentColor
            shadow
                .color
                .resolve_to_absolute(&AbsoluteColor::BLACK)
                .as_color_color(),
        ),
        StyloFilter::Url(_) => return None,
    })
}

/// A `filter` function expressed as a solid colour blended over the element's own layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlendFilter {
    pub(crate) blend: BlendMode,
    pub(crate) color: Color,
}

/// Express a `filter` list made up only of `invert()` and darkening `brightness()` as blends.
///
/// The Vello backends have no colour matrix / component transfer filters and silently drop
/// these functions, whereas they all support blend modes. `SrcAtop` keeps the layer's alpha.
/// Darkening is exact. Inversion is exact for opaque pixels and for black at any alpha;
/// other partially transparent colours come out slightly too light.
///
/// Returns `None` if the list is empty or has any other function, which is then left to the
/// backend as a regular filter.
pub(crate) fn convert_blend_filters(filters: &[StyloFilter]) -> Option<Vec<BlendFilter>> {
    if filters.is_empty() {
        return None;
    }

    filters
        .iter()
        .map(|filter| match filter {
            StyloFilter::Invert(amount) => Some(BlendFilter {
                blend: BlendMode::new(Mix::Difference, Compose::SrcAtop),
                color: Color::WHITE.with_alpha(amount.0.clamp(0.0, 1.0)),
            }),
            StyloFilter::Brightness(amount) if amount.0 <= 1.0 => Some(BlendFilter {
                blend: BlendMode::new(Mix::Normal, Compose::SrcAtop),
                color: Color::BLACK.with_alpha(1.0 - amount.0.max(0.0)),
            }),
            _ => None,
        })
        .collect()
}

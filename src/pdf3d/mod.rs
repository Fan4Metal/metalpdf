//! 3D artwork in PDF documents: the 3D annotations (ISO 32000 §13.6, a
//! `/3D` annotation whose `/3DD` stream is the model) and the 3D assets
//! of RichMedia annotations (Adobe's extension, what LaTeX's media9
//! writes), found page by page with `pdf::Reader`, since PDFium shows
//! only their posters and hands out neither the model nor its views. The
//! model is a U3D (ECMA-363) or PRC (ISO 14739-1) stream; it is read out
//! when wanted (`extract`), not kept.

pub mod pdf;

use std::collections::HashSet;
use std::path::Path;

use pdf::{Dict, Obj, Reader, text_string};

pub use pdf::Error;

/// The format of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    U3d,
    Prc,
    /// Not said, and not looked at yet.
    Unknown,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::U3d => "u3d",
            Format::Prc => "prc",
            Format::Unknown => "bin",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::U3d => "U3D",
            Format::Prc => "PRC",
            Format::Unknown => "3D",
        }
    }

    /// Whether the viewer can show a model of this format.
    pub fn viewable(self) -> bool {
        matches!(self, Format::Prc | Format::U3d)
    }

    /// By the data's first bytes.
    pub fn sniff(data: &[u8]) -> Format {
        if data.starts_with(b"U3D\0") {
            Format::U3d
        } else if data.starts_with(b"PRC") {
            Format::Prc
        } else {
            Format::Unknown
        }
    }
}

/// When the model replaces the poster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    /// When the reader clicks it (`XA`, the default).
    Click,
    /// When its page is opened (`PO`) or becomes visible (`PV`).
    PageOpen,
    PageVisible,
}

/// How a view projects the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    /// `fov` degrees across the dimension `binding` names.
    Perspective { fov: f32, binding: Binding },
    /// Orthographic: `scale` (`OS`) world units… the view box is
    /// `binding`'s dimension of the annotation over `scale`.
    Orthographic { scale: f32, binding: Binding },
}

/// Which dimension of the view box a projection's size is given for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Width,
    Height,
    Min,
    Max,
}

/// A view the document gives (a `3DView` dictionary).
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// Its external name (`XN`), else its internal one (`IN`).
    pub name: String,
    pub internal_name: Option<String>,
    /// The camera to world matrix (`C2W`): the camera's X, Y and Z axes
    /// and its position, 12 numbers. The camera looks along +Z, Y up and,
    /// as files are written, X to the viewer's left.
    pub c2w: Option<[f32; 12]>,
    /// The distance from the camera to the centre of orbit, along +Z.
    pub orbit: Option<f32>,
    pub projection: Option<Projection>,
    /// The background colour (`BG` `C`), RGB 0–1.
    pub background: Option<[f32; 3]>,
    /// The render mode's name (`RM` `Subtype`): `Solid`, `SolidOutline`…
    pub render_mode: Option<String>,
    /// The lighting scheme's name (`LS` `Subtype`): `Artwork`, `Headlamp`…
    pub lighting: Option<String>,
    /// What the view says of the model's nodes (`NA`), by name.
    pub nodes: Vec<ViewNode>,
    /// The nodes are put back as the model has them before `nodes` is
    /// applied (`NR`); else they stay as the view before left them.
    pub reset_nodes: bool,
    /// The cross sections (`SA`); none when the view has none.
    pub sections: Vec<CrossSection>,
}

/// A cross section a view gives (a `3DCrossSection` dictionary, ISO
/// 32000-2, 13.6.4.6): a plane through `center` cuts away the model on
/// the side its normal points to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrossSection {
    /// `C`: a point of the plane, in world space.
    pub center: [f32; 3],
    /// `O`: exactly one `None`, the axis the plane starts perpendicular
    /// to; the others, degrees about their axes, applied in order.
    pub orientation: [Option<f32>; 3],
    /// `PV` (PDF 2.0): the plane is drawn, in `PC` at the opacity `PO`.
    pub plane_visible: bool,
    pub plane_color: [f32; 3],
    pub plane_opacity: f32,
    /// `IV`: where the plane cuts the model is drawn in `IC`.
    pub intersection_visible: bool,
    pub intersection_color: [f32; 3],
    /// `ST` (PDF 2.0): what is cut away is drawn see-through.
    pub transparent: bool,
    /// `SC` (PDF 2.0): the cut is filled (section caps).
    pub caps: bool,
}

impl Default for CrossSection {
    fn default() -> CrossSection {
        CrossSection {
            center: [0.0; 3],
            orientation: [None, Some(0.0), Some(0.0)],
            plane_visible: true,
            plane_color: [1.0; 3],
            plane_opacity: 0.5,
            intersection_visible: false,
            intersection_color: [0.0, 1.0, 0.0],
            transparent: false,
            caps: false,
        }
    }
}

/// What a view says of the nodes of one name (a `3DNode` dictionary);
/// `None` leaves that as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewNode {
    /// `N`: for a PRC model, `name.identifier` (`prc::scene::reference`).
    pub name: String,
    /// `V`.
    pub visible: Option<bool>,
    /// `O`, 0–1.
    pub opacity: Option<f32>,
}

/// A 3D artwork on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Artwork {
    pub page: usize,
    /// The annotation's rectangle in page space: left, bottom, right, top.
    pub rect: [f32; 4],
    /// `NM`, else `Contents`, else empty.
    pub name: String,
    pub format: Format,
    /// The stream object holding the model.
    pub stream: u32,
    /// The asset's file name, for RichMedia (`dice.u3d`).
    pub file_name: Option<String>,
    pub views: Vec<View>,
    /// The view to start with: an index into `views`, or a view of its own
    /// (a `3DV` that is a dictionary not in `VA`).
    pub initial: Option<View>,
    pub activation: Activation,
    /// A RichMedia annotation (else `/3D`).
    pub rich_media: bool,
}

/// Every 3D artwork of the document at `path`, page by page.
pub fn find(path: &Path) -> Result<Vec<Artwork>, Error> {
    let mut reader = Reader::open(path)?;
    find_in(&mut reader)
}

pub fn find_in(reader: &mut Reader) -> Result<Vec<Artwork>, Error> {
    let root = reader.root()?;
    let pages = root.get("Pages").cloned().unwrap_or(Obj::Null);
    let mut out = Vec::new();
    let mut page = 0usize;
    let mut seen = HashSet::new();
    // The page tree depth first, kids in order.
    let mut stack: Vec<Obj> = vec![pages];
    while let Some(node) = stack.pop() {
        if let Obj::Ref(n, _) = node
            && !seen.insert(n)
        {
            continue;
        }
        let Some(dict) = reader.resolve(&node)?.as_dict().cloned() else { continue };
        let kids = dict.get("Kids").map(|k| reader.resolve(k)).transpose()?;
        let is_pages = dict.get("Type").is_some_and(|t| t.is_name("Pages")) || (kids.is_some() && !dict.get("Type").is_some_and(|t| t.is_name("Page")));
        if is_pages {
            if let Some(Obj::Array(kids)) = kids {
                for kid in kids.into_iter().rev() {
                    stack.push(kid);
                }
            }
            continue;
        }
        let annots = match dict.get("Annots") {
            Some(a) => reader.resolve(a)?,
            None => Obj::Null,
        };
        for annot in annots.as_array().unwrap_or(&[]) {
            let Ok(Some(a)) = reader.resolve(annot).map(|o| o.as_dict().cloned()) else { continue };
            let subtype = a.get("Subtype");
            let found = if subtype.is_some_and(|s| s.is_name("3D")) {
                three_d(reader, &a, page)
            } else if subtype.is_some_and(|s| s.is_name("RichMedia")) {
                rich_media(reader, &a, page)
            } else {
                continue;
            };
            match found {
                Ok(Some(artwork)) => out.push(artwork),
                Ok(None) => {}
                Err(e) => log::debug!("3D annotation on page {} skipped: {e}", page + 1),
            }
        }
        page += 1;
        if page > 1_000_000 {
            break;
        }
    }
    Ok(out)
}

/// The model's bytes, filters applied.
pub fn extract(path: &Path, artwork: &Artwork) -> Result<Vec<u8>, Error> {
    let mut reader = Reader::open(path)?;
    extract_in(&mut reader, artwork)
}

pub fn extract_in(reader: &mut Reader, artwork: &Artwork) -> Result<Vec<u8>, Error> {
    match reader.get(artwork.stream)? {
        Obj::Stream(s) => reader.decode(&s),
        _ => Err(Error::Bad("the 3D stream is gone".into())),
    }
}

/// The rectangle of an annotation, normalised.
fn rect_of(reader: &mut Reader, a: &Dict) -> Result<Option<[f32; 4]>, Error> {
    let Some(r) = a.get("Rect") else { return Ok(None) };
    let r = reader.resolve(r)?;
    let mut v = [0f32; 4];
    let items = r.as_array().unwrap_or(&[]);
    if items.len() < 4 {
        return Ok(None);
    }
    for (i, item) in items.iter().take(4).enumerate() {
        v[i] = reader.resolve(item)?.as_f64().unwrap_or(0.0) as f32;
    }
    Ok(Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])]))
}

fn name_of(a: &Dict) -> String {
    a.get("NM").or_else(|| a.get("Contents")).and_then(Obj::as_str).map(text_string).unwrap_or_default()
}

fn activation_of(condition: Option<&Obj>) -> Activation {
    match condition.and_then(Obj::as_name) {
        Some(b"PO") => Activation::PageOpen,
        Some(b"PV") => Activation::PageVisible,
        _ => Activation::Click,
    }
}

/// A `/3D` annotation: `3DD` is the stream (or a reference dictionary
/// naming it), `VA` its views, `DV` its default, `3DV` the annotation's
/// own choice, `3DA` the activation.
fn three_d(reader: &mut Reader, a: &Dict, page: usize) -> Result<Option<Artwork>, Error> {
    let Some(rect) = rect_of(reader, a)? else { return Ok(None) };
    let mut target = a.get("3DD").cloned().unwrap_or(Obj::Null);
    let mut stream_num = None;
    let mut dict = None;
    for _ in 0..4 {
        let Obj::Ref(n, _) = target else { break };
        let obj = reader.get(n)?;
        match obj {
            Obj::Stream(s) => {
                stream_num = Some(n);
                dict = Some(s.dict);
                break;
            }
            // A 3D reference dictionary: `/Type /3DRef /3DD stream`.
            Obj::Dict(d) => target = d.get("3DD").cloned().unwrap_or(Obj::Null),
            _ => break,
        }
    }
    let (Some(stream), Some(dict)) = (stream_num, dict) else { return Ok(None) };
    let format = match dict.get("Subtype").and_then(Obj::as_name) {
        Some(b"U3D") => Format::U3d,
        Some(b"PRC") => Format::Prc,
        _ => Format::Unknown,
    };
    let views = views_of(reader, dict.get("VA"))?;
    // The default view of the stream: an index, a name, a dictionary, or
    // the first or last of `VA`.
    let default = pick_view(reader, dict.get("DV"), &views, None)?;
    let initial = match a.get("3DV") {
        Some(v) => pick_view(reader, Some(v), &views, default.clone())?,
        None => default,
    }
    .or_else(|| views.first().cloned());
    let activation = match a.get("3DA").map(|d| reader.resolve(d)).transpose()? {
        Some(Obj::Dict(d)) => activation_of(d.get("A")),
        _ => Activation::Click,
    };
    Ok(Some(Artwork { page, rect, name: name_of(a), format, stream, file_name: None, views, initial, activation, rich_media: false }))
}

/// A RichMedia annotation with a 3D configuration: the first instance's
/// asset is the model, `RichMediaContent` `Views` the views, the settings'
/// activation its condition and view.
fn rich_media(reader: &mut Reader, a: &Dict, page: usize) -> Result<Option<Artwork>, Error> {
    let Some(rect) = rect_of(reader, a)? else { return Ok(None) };
    let Some(content) = a.get("RichMediaContent").map(|c| reader.resolve(c)).transpose()? else { return Ok(None) };
    let Some(content) = content.as_dict().cloned() else { return Ok(None) };
    let configs = match content.get("Configurations") {
        Some(c) => reader.resolve(c)?,
        None => Obj::Null,
    };
    let mut asset = None;
    for config in configs.as_array().unwrap_or(&[]) {
        let Some(config) = reader.resolve(config)?.as_dict().cloned() else { continue };
        if !config.get("Subtype").is_some_and(|s| s.is_name("3D")) {
            continue;
        }
        let instances = match config.get("Instances") {
            Some(i) => reader.resolve(i)?,
            None => Obj::Null,
        };
        for instance in instances.as_array().unwrap_or(&[]) {
            let Some(instance) = reader.resolve(instance)?.as_dict().cloned() else { continue };
            if let Some(a) = instance.get("Asset") {
                asset = Some(a.clone());
                break;
            }
        }
        if asset.is_some() {
            break;
        }
    }
    let Some(asset) = asset else { return Ok(None) };
    let Some(spec) = reader.resolve(&asset)?.as_dict().cloned() else { return Ok(None) };
    let file_name = spec.get("UF").or_else(|| spec.get("F")).and_then(Obj::as_str).map(text_string);
    let ef = match spec.get("EF") {
        Some(e) => reader.resolve(e)?,
        None => Obj::Null,
    };
    let Some(ef) = ef.as_dict() else { return Ok(None) };
    let Some(Obj::Ref(stream, _)) = ef.get("F").or_else(|| ef.get("UF")).cloned() else { return Ok(None) };
    let format = match file_name.as_deref().and_then(|n| n.rsplit('.').next()).map(str::to_ascii_lowercase).as_deref() {
        Some("u3d") => Format::U3d,
        Some("prc") => Format::Prc,
        _ => Format::Unknown,
    };
    let views = views_of(reader, content.get("Views"))?;
    let settings = match a.get("RichMediaSettings") {
        Some(s) => reader.resolve(s)?,
        None => Obj::Null,
    };
    let activation_dict = match settings.as_dict().and_then(|s| s.get("Activation")) {
        Some(d) => reader.resolve(d)?.as_dict().cloned(),
        None => None,
    };
    let activation = activation_of(activation_dict.as_ref().and_then(|d| d.get("Condition")));
    let initial = match activation_dict.as_ref().and_then(|d| d.get("View")) {
        Some(v) => pick_view(reader, Some(v), &views, None)?,
        None => None,
    }
    .or_else(|| views.first().cloned());
    Ok(Some(Artwork { page, rect, name: name_of(a), format, stream, file_name, views, initial, activation, rich_media: true }))
}

fn views_of(reader: &mut Reader, va: Option<&Obj>) -> Result<Vec<View>, Error> {
    let Some(va) = va else { return Ok(Vec::new()) };
    let va = reader.resolve(va)?;
    let mut views = Vec::new();
    for v in va.as_array().unwrap_or(&[]) {
        if let Some(d) = reader.resolve(v)?.as_dict().cloned() {
            views.push(view_of(reader, &d)?);
        }
    }
    Ok(views)
}

/// A view chosen by `choice`: a dictionary, an index into `views`, an
/// internal name, or `/F` (first), `/L` (last), `/D` (`default`).
fn pick_view(reader: &mut Reader, choice: Option<&Obj>, views: &[View], default: Option<View>) -> Result<Option<View>, Error> {
    let Some(choice) = choice else { return Ok(None) };
    Ok(match reader.resolve(choice)? {
        Obj::Dict(d) => Some(view_of(reader, &d)?),
        Obj::Int(i) => usize::try_from(i).ok().and_then(|i| views.get(i)).cloned(),
        Obj::Str(s) => {
            let name = text_string(&s);
            views.iter().find(|v| v.internal_name.as_deref() == Some(name.as_str())).cloned()
        }
        Obj::Name(n) => match n.as_slice() {
            b"F" => views.first().cloned(),
            b"L" => views.last().cloned(),
            b"D" => default,
            _ => None,
        },
        _ => None,
    })
}

fn view_of(reader: &mut Reader, d: &Dict) -> Result<View, Error> {
    let string = |key: &str| d.get(key).and_then(Obj::as_str).map(text_string);
    let internal_name = string("IN");
    let name = string("XN").or_else(|| internal_name.clone()).unwrap_or_default();
    let mut c2w = None;
    if let Some(m) = d.get("C2W") {
        let m = reader.resolve(m)?;
        let items = m.as_array().unwrap_or(&[]);
        if items.len() >= 12 {
            let mut v = [0f32; 12];
            for (i, item) in items.iter().take(12).enumerate() {
                v[i] = item.as_f64().unwrap_or(0.0) as f32;
            }
            c2w = Some(v);
        }
    }
    let orbit = match d.get("CO") {
        Some(c) => reader.resolve(c)?.as_f64().map(|v| v as f32),
        None => None,
    };
    let sub = |reader: &mut Reader, key: &str| -> Result<Option<Dict>, Error> {
        Ok(match d.get(key) {
            Some(v) => reader.resolve(v)?.as_dict().cloned(),
            None => None,
        })
    };
    let projection = sub(reader, "P")?.map(|p| {
        let binding = |key: &str, default: Binding| match p.get(key).and_then(Obj::as_name) {
            Some(b"W") => Binding::Width,
            Some(b"H") => Binding::Height,
            Some(b"Min") => Binding::Min,
            Some(b"Max") => Binding::Max,
            _ => default,
        };
        if p.get("Subtype").is_some_and(|s| s.is_name("O")) {
            Projection::Orthographic { scale: p.get("OS").and_then(Obj::as_f64).unwrap_or(1.0) as f32, binding: binding("OB", Binding::Width) }
        } else {
            Projection::Perspective { fov: p.get("FOV").and_then(Obj::as_f64).unwrap_or(90.0) as f32, binding: binding("PS", Binding::Width) }
        }
    });
    let background = sub(reader, "BG")?.and_then(|bg| {
        let c = bg.get("C")?.as_array()?;
        if c.len() < 3 {
            return None;
        }
        Some([c[0].as_f64()? as f32, c[1].as_f64()? as f32, c[2].as_f64()? as f32])
    });
    let subtype_name = |dict: Option<Dict>| dict.and_then(|x| x.get("Subtype").and_then(Obj::as_name).map(|n| String::from_utf8_lossy(n).into_owned()));
    let render_mode = subtype_name(sub(reader, "RM")?);
    let lighting = subtype_name(sub(reader, "LS")?);
    let mut nodes = Vec::new();
    let list = match d.get("NA") {
        Some(a) => reader.resolve(a)?,
        None => Obj::Null,
    };
    for node in list.as_array().unwrap_or(&[]) {
        let Some(n) = reader.resolve(node)?.as_dict().cloned() else { continue };
        let Some(name) = n.get("N").and_then(Obj::as_str).map(text_string) else { continue };
        let visible = match n.get("V") {
            Some(v) => match reader.resolve(v)? {
                Obj::Bool(b) => Some(b),
                _ => None,
            },
            None => None,
        };
        let opacity = match n.get("O") {
            Some(o) => reader.resolve(o)?.as_f64().filter(|o| o.is_finite()).map(|o| o.clamp(0.0, 1.0) as f32),
            None => None,
        };
        nodes.push(ViewNode { name, visible, opacity });
    }
    let reset_nodes = matches!(d.get("NR"), Some(Obj::Bool(true)));
    let mut sections = Vec::new();
    if let Some(sa) = d.get("SA") {
        let sa = reader.resolve(sa)?;
        for s in sa.as_array().unwrap_or(&[]) {
            if let Some(s) = reader.resolve(s)?.as_dict().cloned() {
                sections.push(section_of(reader, &s)?);
            }
        }
    }
    Ok(View { name, internal_name, c2w, orbit, projection, background, render_mode, lighting, nodes, reset_nodes, sections })
}

fn section_of(reader: &mut Reader, d: &Dict) -> Result<CrossSection, Error> {
    let mut s = CrossSection::default();
    let mut get = |key: &str| -> Result<Option<Obj>, Error> {
        match d.get(key) {
            Some(v) => reader.resolve(v).map(Some),
            None => Ok(None),
        }
    };
    let number = |o: &Obj| o.as_f64().filter(|v| v.is_finite());
    if let Some(c) = get("C")?
        && let Some(c) = c.as_array()
        && let [x, y, z] = c
        && let (Some(x), Some(y), Some(z)) = (number(x), number(y), number(z))
    {
        s.center = [x as f32, y as f32, z as f32];
    }
    // Exactly one null; anything else keeps the default.
    if let Some(o) = get("O")?
        && let Some(o) = o.as_array()
        && o.len() == 3
    {
        let values: Vec<Option<f32>> = o.iter().map(|v| number(v).map(|v| v as f32)).collect();
        let nulls = o.iter().filter(|v| matches!(v, Obj::Null)).count();
        let others = values.iter().filter(|v| v.is_some()).count();
        if nulls == 1 && others == 2 {
            s.orientation = [values[0], values[1], values[2]];
        }
    }
    let flag = |o: Option<Obj>, default: bool| match o {
        Some(Obj::Bool(b)) => b,
        _ => default,
    };
    s.plane_visible = flag(get("PV")?, s.plane_visible);
    s.intersection_visible = flag(get("IV")?, s.intersection_visible);
    s.transparent = flag(get("ST")?, s.transparent);
    s.caps = flag(get("SC")?, s.caps);
    if let Some(o) = get("PO")?.as_ref().and_then(number) {
        s.plane_opacity = o.clamp(0.0, 1.0) as f32;
    }
    if let Some(c) = get("PC")?.as_ref().and_then(color_of) {
        s.plane_color = c;
    }
    if let Some(c) = get("IC")?.as_ref().and_then(color_of) {
        s.intersection_color = c;
    }
    Ok(s)
}

/// A colour as a cross section gives it: a colour space's name, then its
/// components.
fn color_of(o: &Obj) -> Option<[f32; 3]> {
    let a = o.as_array()?;
    let (space, values) = a.split_first()?;
    let n: Vec<f32> = values.iter().map(|v| v.as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0) as f32)).collect::<Option<_>>()?;
    match (space.as_name()?, n.as_slice()) {
        (b"DeviceRGB", &[r, g, b]) => Some([r, g, b]),
        (b"DeviceGray", &[g]) => Some([g; 3]),
        (b"DeviceCMYK", &[c, m, y, k]) => Some([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::pdf::{deflate, write_test_pdf};
    use super::*;

    fn stream(body: &[u8], extra: &str) -> Vec<u8> {
        let z = deflate(body);
        [format!("<< {extra} /Length {} /Filter /FlateDecode >>\nstream\n", z.len()).into_bytes(), z, b"\nendstream".to_vec()].concat()
    }

    #[test]
    fn a_3d_annotation_is_found_with_its_views() {
        let model = stream(b"PRC\x00\x01", "/Type /3D /Subtype /PRC /VA [6 0 R 7 0 R] /DV 1");
        let pdf = write_test_pdf(
            &[
                b"<< /Type /Catalog /Pages 2 0 R >>",
                b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] >>",
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Annots [8 0 R] >>",
                &model,
                b"<< /Type /3DView /XN (Front) /IN (F) /C2W [1 0 0 0 0 1 0 -1 0 0 -10 0] /CO 10 /P << /Subtype /P /FOV 30 /PS /Min >> >>",
                b"<< /Type /3DView /XN (Iso) /C2W [1 0 0 0 1 0 0 0 1 0 0 -5] /CO 5 /P << /Subtype /O /OS 0.5 /OB /Min >> /BG << /Subtype /SC /C [1 1 1] >> /RM << /Subtype /SolidOutline >> /LS << /Subtype /Headlamp >> /SA [<< /C [1 2 3] /O [0 90 null] /IV true /IC [/DeviceRGB 1 0 0] /PC [/DeviceGray 0.5] /PO 0.25 /PV false /SC true /ST false >> << /O [0 0 0] >>] /NR true /NA [<< /Type /3DNode /N (Dimension.1.87e5) /V true >> << /N (Body.02) /V false /O 0.5 >> << /V true >>] >>",
                b"<< /Type /Annot /Subtype /3D /Rect [550 750 50 50] /NM (part) /3DD 5 0 R /3DA << /A /PO >> >>",
            ],
            1,
        );
        let mut r = Reader::from_bytes(pdf).unwrap();
        let found = find_in(&mut r).unwrap();
        assert_eq!(found.len(), 1);
        let a = &found[0];
        assert_eq!(a.page, 1);
        assert_eq!(a.rect, [50.0, 50.0, 550.0, 750.0]);
        assert_eq!(a.name, "part");
        assert_eq!(a.format, Format::Prc);
        assert_eq!(a.activation, Activation::PageOpen);
        assert_eq!(a.views.len(), 2);
        assert_eq!(a.views[0].projection, Some(Projection::Perspective { fov: 30.0, binding: Binding::Min }));
        // No `3DV`: the stream's default, view 1.
        let initial = a.initial.as_ref().unwrap();
        assert_eq!(initial.name, "Iso");
        assert_eq!(initial.projection, Some(Projection::Orthographic { scale: 0.5, binding: Binding::Min }));
        assert_eq!(initial.background, Some([1.0, 1.0, 1.0]));
        assert_eq!(initial.render_mode.as_deref(), Some("SolidOutline"));
        assert_eq!(initial.lighting.as_deref(), Some("Headlamp"));
        assert!(initial.reset_nodes && !a.views[0].reset_nodes);
        assert_eq!(
            initial.sections,
            vec![
                CrossSection {
                    center: [1.0, 2.0, 3.0],
                    orientation: [Some(0.0), Some(90.0), None],
                    plane_visible: false,
                    plane_color: [0.5; 3],
                    plane_opacity: 0.25,
                    intersection_visible: true,
                    intersection_color: [1.0, 0.0, 0.0],
                    transparent: false,
                    caps: true,
                },
                // An orientation without a null is not one: the default's.
                CrossSection::default(),
            ]
        );
        assert!(a.views[0].sections.is_empty());
        assert_eq!(
            initial.nodes,
            vec![ViewNode { name: "Dimension.1.87e5".into(), visible: Some(true), opacity: None }, ViewNode { name: "Body.02".into(), visible: Some(false), opacity: Some(0.5) }],
            "a node without a name is passed over"
        );
        assert_eq!(extract_in(&mut r, a).unwrap(), b"PRC\x00\x01");
    }

    #[test]
    fn a_rich_media_3d_asset_is_found() {
        let model = stream(b"U3D\0data", "/Type /EmbeddedFile");
        let pdf = write_test_pdf(
            &[
                b"<< /Type /Catalog /Pages 2 0 R >>",
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Annots [9 0 R] >>",
                &model,
                b"<< /Type /Filespec /F (dice.u3d) /EF << /F 4 0 R >> >>",
                b"<< /Type /RichMediaInstance /Subtype /3D /Asset 5 0 R >>",
                b"<< /Type /RichMediaConfiguration /Subtype /3D /Instances [6 0 R] >>",
                b"<< /Type /RichMediaContent /Assets << /Names [(dice.u3d) 5 0 R] >> /Configurations [7 0 R] /Views [<< /XN (Default) /C2W [1 0 0 0 1 0 0 0 1 0 0 0] >>] >>",
                b"<< /Type /Annot /Subtype /RichMedia /Rect [10 10 110 110] /NM (dice) /RichMediaContent 8 0 R /RichMediaSettings << /Activation << /Condition /XA >> >> >>",
            ],
            1,
        );
        let mut r = Reader::from_bytes(pdf).unwrap();
        let found = find_in(&mut r).unwrap();
        assert_eq!(found.len(), 1);
        let a = &found[0];
        assert!(a.rich_media);
        assert_eq!(a.format, Format::U3d);
        assert_eq!(a.file_name.as_deref(), Some("dice.u3d"));
        assert_eq!(a.activation, Activation::Click);
        assert_eq!(a.initial.as_ref().map(|v| v.name.as_str()), Some("Default"));
        assert_eq!(Format::sniff(&extract_in(&mut r, a).unwrap()), Format::U3d);
    }

    /// The media9 manual and the user's SOLIDWORKS part, when present in
    /// `local/` (not in the repository).
    #[test]
    #[ignore]
    fn real_files_are_read() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("local");
        let media9 = root.join("3d/media9/media9/doc/media9.pdf");
        if media9.exists() {
            let found = find(&media9).unwrap();
            let names: Vec<_> = found.iter().map(|a| (a.page, a.name.clone(), a.format)).collect();
            eprintln!("media9: {names:?}");
            assert_eq!(found.len(), 3, "{names:?}");
            for a in &found {
                assert_eq!(Format::sniff(&extract(&media9, a).unwrap()), a.format, "{}", a.name);
            }
        }
        let part = root.join("Деталь8.pdf");
        if part.exists() {
            let found = find(&part).unwrap();
            assert_eq!(found.len(), 1);
            let a = &found[0];
            eprintln!("{a:#?}");
            assert_eq!(a.format, Format::Prc);
            assert_eq!(a.activation, Activation::PageOpen);
            assert_eq!(a.initial.as_ref().and_then(|v| v.lighting.as_deref()), Some("Headlamp"));
            assert_eq!(extract(&part, a).unwrap().len(), 5677);
        }
    }

    /// How long `find` takes on every PDF under `METALPDF_FIND_DIR` (it
    /// runs beside the first render of every document opened), slowest
    /// last.
    #[test]
    #[ignore]
    fn finding_takes_this_long() {
        let Ok(dir) = std::env::var("METALPDF_FIND_DIR") else { return };
        let mut files = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(dir)];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")) {
                    files.push(p);
                }
            }
        }
        let mut times = Vec::new();
        for p in files {
            let started = std::time::Instant::now();
            let found = find(&p);
            let ms = started.elapsed().as_secs_f64() * 1e3;
            let what = match &found {
                Ok(f) => format!("{} found", f.len()),
                Err(e) => format!("{e}"),
            };
            times.push((ms, std::fs::metadata(&p).map_or(0, |m| m.len()), p.file_name().unwrap().to_string_lossy().into_owned(), what));
        }
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (ms, size, name, what) in &times {
            eprintln!("{ms:8.1} ms {:7} KB  {name}: {what}", size / 1024);
        }
        let total: f64 = times.iter().map(|t| t.0).sum();
        eprintln!("{} files, {total:.0} ms in all", times.len());
    }

    /// The 3D artwork of the files in `METALPDF_3D_FILES` (`;` between
    /// them): what is found, and whether each model becomes a scene.
    #[test]
    #[ignore]
    fn the_files_named_are_surveyed() {
        let Ok(list) = std::env::var("METALPDF_3D_FILES") else { return };
        for path in list.split(';').filter(|s| !s.is_empty()) {
            let path = Path::new(path);
            eprintln!("== {}", path.display());
            let found = match find(path) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("   not read: {e:?}");
                    continue;
                }
            };
            for a in &found {
                let views: Vec<_> = a.views.iter().map(|v| v.name.as_str()).collect();
                eprintln!("   page {} {:?} {:?} {:?} rect {:?} views {views:?} rich media {}", a.page, a.name, a.format, a.activation, a.rect, a.rich_media);
                eprintln!("   initial {:?}", a.initial);
                let data = match extract(path, a) {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("   not extracted: {e:?}");
                        continue;
                    }
                };
                eprintln!("   {} bytes, sniffed {:?}", data.len(), Format::sniff(&data));
                if a.format == Format::Prc {
                    match crate::prc::read(&data) {
                        Ok(file) => {
                            eprintln!("   sections {:?}", file.sections);
                            eprintln!("   roots {:?}", file.model.product_occurrences.iter().map(|r| (r.root_index, r.product_occurrence_is_active)).collect::<Vec<_>>());
                            for (i, s) in file.structures.iter().enumerate() {
                                let kinds: Vec<_> = s.tessellation.tess.iter().map(|t| crate::prc::types::name_of(t.id_type)).collect();
                                eprintln!("   structure {i}: {} products, {} parts, tessellations {kinds:?}", s.tree.products.len(), s.tree.parts.len());
                                for (p, o) in s.tree.products.iter().enumerate() {
                                    let r = &o.references_product_occurrence;
                                    eprintln!("     product {p} {:?} part {} prototype {} external {} sons {:?} flags {:#x} behaviour {:#x}", o.base.base.base.entity_name.name, r.biased_index_part, r.biased_index_prototype, r.biased_index_external_data, r.index_child_occurrence, o.product_information.product_information_flags, o.base.graphics_content.behavior_bit_field);
                                }
                                for (p, part) in s.tree.parts.iter().enumerate() {
                                    let items: Vec<_> = part.representation_items.iter().map(|it| it.data.as_ref().map(|d| format!("{:?}", std::mem::discriminant(d))).unwrap_or_default()).collect();
                                    eprintln!("     part {p}: {} items {items:?}", part.representation_items.len());
                                }
                            }
                        }
                        Err(e) => eprintln!("   not read: {e}"),
                    }
                    let started = std::time::Instant::now();
                    match crate::prc::scene_of(&data) {
                        Ok(s) => eprintln!("   scene: {} meshes, {} nodes, {} triangles, bounds {:?}, notes {:?} ({:?})", s.meshes.len(), s.nodes.len(), s.triangle_count(), s.bounds(), s.notes, started.elapsed()),
                        Err(e) => eprintln!("   no scene: {e:?} ({:?})", started.elapsed()),
                    }
                } else if Format::sniff(&data) == Format::U3d {
                    let started = std::time::Instant::now();
                    match crate::u3d::scene_of(&data) {
                        Ok(s) => eprintln!("   scene: {} meshes, {} nodes, {} triangles, bounds {:?}, notes {:?} ({:?})", s.meshes.len(), s.nodes.len(), s.triangle_count(), s.bounds(), s.notes, started.elapsed()),
                        Err(e) => eprintln!("   no scene: {e} ({:?})", started.elapsed()),
                    }
                }
            }
        }
    }
}

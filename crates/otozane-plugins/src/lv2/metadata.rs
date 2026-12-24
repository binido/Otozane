//! LV2 bundle manifest and plugin Turtle metadata extraction.

use super::turtle::{Graph, RDF_TYPE, Term, file_uri_to_path};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const LV2_PREFIX: &str = "http://lv2plug.in/ns/lv2core#";
pub const LV2_PLUGIN: &str = "http://lv2plug.in/ns/lv2core#Plugin";
pub const LV2_INSTRUMENT_PLUGIN: &str = "http://lv2plug.in/ns/lv2core#InstrumentPlugin";
pub const LV2_BINARY: &str = "http://lv2plug.in/ns/lv2core#binary";
pub const LV2_PORT: &str = "http://lv2plug.in/ns/lv2core#port";
pub const LV2_INDEX: &str = "http://lv2plug.in/ns/lv2core#index";
pub const LV2_SYMBOL: &str = "http://lv2plug.in/ns/lv2core#symbol";
pub const LV2_NAME: &str = "http://lv2plug.in/ns/lv2core#name";
pub const LV2_DEFAULT: &str = "http://lv2plug.in/ns/lv2core#default";
pub const LV2_MINIMUM: &str = "http://lv2plug.in/ns/lv2core#minimum";
pub const LV2_MAXIMUM: &str = "http://lv2plug.in/ns/lv2core#maximum";
pub const LV2_AUDIO_PORT: &str = "http://lv2plug.in/ns/lv2core#AudioPort";
pub const LV2_CONTROL_PORT: &str = "http://lv2plug.in/ns/lv2core#ControlPort";
pub const LV2_CV_PORT: &str = "http://lv2plug.in/ns/lv2core#CVPort";
pub const ATOM_PORT: &str = "http://lv2plug.in/ns/ext/atom#AtomPort";
pub const EVENT_PORT: &str = "http://lv2plug.in/ns/ext/event#EventPort";
pub const LV2_INPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#InputPort";
pub const LV2_OUTPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#OutputPort";
pub const LV2_CONNECTION_OPTIONAL: &str = "http://lv2plug.in/ns/lv2core#connectionOptional";
pub const LV2_PORT_PROPERTY: &str = "http://lv2plug.in/ns/lv2core#portProperty";
pub const LV2_TOGGLED: &str = "http://lv2plug.in/ns/lv2core#toggled";
pub const LV2_INTEGER: &str = "http://lv2plug.in/ns/lv2core#integer";
pub const LV2_ENUMERATION: &str = "http://lv2plug.in/ns/lv2core#enumeration";
pub const LV2_REPORTS_LATENCY: &str = "http://lv2plug.in/ns/lv2core#reportsLatency";
pub const LV2_LATENCY: &str = "http://lv2plug.in/ns/lv2core#latency";
pub const LV2_SAMPLE_RATE: &str = "http://lv2plug.in/ns/lv2core#sampleRate";
pub const LV2_SCALE_POINT: &str = "http://lv2plug.in/ns/lv2core#scalePoint";
pub const LV2_DESIGNATION: &str = "http://lv2plug.in/ns/lv2core#designation";
pub const LV2_ENABLED: &str = "http://lv2plug.in/ns/lv2core#enabled";
pub const LV2_REQUIRED_FEATURE: &str = "http://lv2plug.in/ns/lv2core#requiredFeature";
pub const LV2_EXTENSION_DATA: &str = "http://lv2plug.in/ns/lv2core#extensionData";

pub const LV2_HARD_RT_CAPABLE: &str = "http://lv2plug.in/ns/lv2core#hardRTCapable";
pub const LV2_IS_LIVE: &str = "http://lv2plug.in/ns/lv2core#isLive";
pub const LV2_IN_PLACE_BROKEN: &str = "http://lv2plug.in/ns/lv2core#inPlaceBroken";
pub const URID_MAP_URI: &str = "http://lv2plug.in/ns/ext/urid#map";
pub const URID_UNMAP_URI: &str = "http://lv2plug.in/ns/ext/urid#unmap";
pub const BUF_SIZE_BOUNDED: &str = "http://lv2plug.in/ns/ext/buf-size#boundedBlockLength";
pub const OPTIONS_OPTIONS_URI: &str = "http://lv2plug.in/ns/ext/options#options";
pub const STATE_INTERFACE_URI: &str = "http://lv2plug.in/ns/ext/state#interface";

pub const PPROPS_LOGARITHMIC: &str = "http://lv2plug.in/ns/ext/port-props#logarithmic";
pub const LV2_LOGARITHMIC: &str = "http://lv2plug.in/ns/lv2core#logarithmic";
pub const PPROPS_NOT_ON_GUI: &str = "http://lv2plug.in/ns/ext/port-props#notOnGUI";

pub const RDFS_SEE_ALSO: &str = "http://www.w3.org/2000/01/rdf-schema#seeAlso";
pub const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
pub const RDF_VALUE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#value";
pub const DOAP_NAME: &str = "http://usefulinc.com/ns/doap#name";
pub const DOAP_MAINTAINER: &str = "http://usefulinc.com/ns/doap#maintainer";
pub const DOAP_DEVELOPER: &str = "http://usefulinc.com/ns/doap#developer";
pub const FOAF_NAME: &str = "http://xmlns.com/foaf/0.1/name";
pub const UNITS_UNIT: &str = "http://lv2plug.in/ns/extensions/units#unit";
pub const UNITS_SYMBOL: &str = "http://lv2plug.in/ns/extensions/units#symbol";

const SUPPORTED_FEATURES: &[&str] = &[
    LV2_HARD_RT_CAPABLE,
    LV2_IS_LIVE,
    LV2_IN_PLACE_BROKEN,
    URID_MAP_URI,
    URID_UNMAP_URI,
    BUF_SIZE_BOUNDED,
    OPTIONS_OPTIONS_URI,
];

#[derive(Debug, Clone)]
pub struct PluginMetadata {
    pub uri: String,
    pub name: String,
    pub vendor: String,
    pub binary: PathBuf,
    pub ports: Vec<PortMeta>,
    pub audio_inputs: usize,
    pub audio_outputs: usize,
    pub latency_port: Option<usize>,
    pub has_state_interface: bool,
}

#[derive(Debug, Clone)]
pub struct PortMeta {
    pub index: usize,
    pub symbol: String,
    pub kind: PortKind,
}

#[derive(Debug, Clone)]
pub enum PortKind {
    AudioInput,
    AudioOutput,
    ControlInput(ControlPortMeta),
    ControlOutput { reports_latency: bool },
    OptionalNull,
}

#[derive(Debug, Clone)]
pub struct ControlPortMeta {
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: String,
    pub toggled: bool,
    pub integer: bool,
    pub logarithmic: bool,
    pub enumeration: bool,
    pub hidden: bool,
    pub bypass: bool,
    pub sample_rate: bool,
    pub scale_points: Vec<(String, f32)>,
}

impl ControlPortMeta {
    pub fn scaled(&self, sample_rate: f32) -> Self {
        if !self.sample_rate {
            return self.clone();
        }
        let mut out = self.clone();
        out.min *= sample_rate;
        out.max *= sample_rate;
        out.default *= sample_rate;
        for (_, val) in &mut out.scale_points {
            *val *= sample_rate;
        }
        out
    }
}

pub fn load_bundle(bundle_dir: &Path) -> Result<Vec<PluginMetadata>, String> {
    if !bundle_dir.exists() {
        return Err(format!("{} does not exist", bundle_dir.display()));
    }
    let bundle_canon = bundle_dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", bundle_dir.display()))?;

    // Discovery deduplicates bundle aliases. Resolve relative declarations
    // against the same directory used to validate the binary link.
    let manifest = bundle_canon.join("manifest.ttl");
    if !manifest.is_file() {
        return Err(format!("{}: missing manifest.ttl", bundle_dir.display()));
    }

    let mut graph = Graph::default();
    graph.parse_file(&manifest)?;

    // Follow rdfs:seeAlso .ttl files inside the bundle.
    let mut parsed_files = HashSet::new();
    if let Ok(canon) = manifest.canonicalize() {
        parsed_files.insert(canon);
    }
    loop {
        let see_also: Vec<PathBuf> = graph
            .triples()
            .iter()
            .filter(|t| t.predicate == RDFS_SEE_ALSO)
            .filter_map(|t| t.object.as_iri().and_then(file_uri_to_path))
            .collect();
        let mut added = false;
        for path in see_also {
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ttl"))
            {
                continue;
            }
            let Ok(canon) = path.canonicalize() else {
                continue;
            };
            if !canon.starts_with(&bundle_canon) || !parsed_files.insert(canon.clone()) {
                continue;
            }
            graph.parse_file(&canon)?;
            added = true;
        }
        if !added {
            break;
        }
    }

    let mut plugin_uris = Vec::new();
    let mut seen_uris = HashSet::new();
    for triple in graph.triples() {
        let is_plugin = (triple.predicate == RDF_TYPE
            && triple
                .object
                .as_iri()
                .is_some_and(|iri| iri.starts_with(LV2_PREFIX) && iri.ends_with("Plugin")))
            || triple.predicate == LV2_BINARY;
        if is_plugin
            && let Some(uri) = triple.subject.as_iri()
            && seen_uris.insert(uri.to_owned())
        {
            plugin_uris.push(uri.to_owned());
        }
    }

    if plugin_uris.is_empty() {
        // Linux LV2 search roots also contain the vocabulary bundles.
        if graph.triples().iter().any(|t| {
            t.predicate == RDF_TYPE
                && matches!(
                    t.object.as_iri(),
                    Some(
                        "http://lv2plug.in/ns/lv2core#Specification"
                            | "http://www.w3.org/2002/07/owl#Ontology"
                    )
                )
        }) {
            return Ok(Vec::new());
        }
        return Err(format!(
            "{}: no LV2 plugins declared in manifest",
            bundle_dir.display()
        ));
    }

    let mut out = Vec::new();
    let mut first_error = None;
    for uri in plugin_uris {
        match parse_plugin(&graph, &uri, &bundle_canon) {
            Ok(Some(meta)) => out.push(meta),
            Ok(None) => {}
            Err(err) => {
                first_error.get_or_insert_with(|| format!("{uri}: {err}"));
            }
        }
    }

    if out.is_empty()
        && let Some(err) = first_error
    {
        return Err(err);
    }
    Ok(out)
}

fn binary_allowed(bundle: &Path, declared: &Path, resolved: &Path) -> bool {
    if resolved.starts_with(bundle) {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;

        // Some distributions share a library between plugin formats via a
        // direct symlink in a system LV2 bundle. Never extend this to user roots.
        let protected = |path: &Path| {
            path.ancestors().all(|p| {
                p.metadata()
                    .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
            })
        };
        bundle.parent() == Some(Path::new("/usr/lib/lv2"))
            && declared.parent() == Some(bundle)
            && declared
                .symlink_metadata()
                .is_ok_and(|m| m.is_symlink() && m.uid() == 0)
            && resolved.starts_with("/usr/lib")
            && resolved.is_file()
            && protected(bundle)
            && protected(resolved)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = declared;
        false
    }
}

fn parse_plugin(
    graph: &Graph,
    uri: &str,
    bundle_canon: &Path,
) -> Result<Option<PluginMetadata>, String> {
    let subject = Term::Iri(uri.to_owned());

    // Exclude instruments.
    if graph.has_triple(&subject, RDF_TYPE, &Term::Iri(LV2_INSTRUMENT_PLUGIN.into())) {
        return Ok(None);
    }

    let binary_term = graph
        .object(&subject, LV2_BINARY)
        .ok_or("missing lv2:binary")?;
    let binary_uri = binary_term.as_iri().ok_or("lv2:binary must be an IRI")?;
    let binary = file_uri_to_path(binary_uri).ok_or("lv2:binary must be a local file")?;
    let binary_canon = binary
        .canonicalize()
        .map_err(|e| format!("cannot locate binary {}: {e}", binary.display()))?;
    if !binary_allowed(bundle_canon, &binary, &binary_canon) {
        return Err("lv2:binary escapes the bundle directory".into());
    }

    // Exclude plugins without both audio input and audio output (for example MIDI-only
    // processors or generators) before rejecting required event ports or features, while
    // preserving diagnostics when an audio plugin declares an untyped/malformed required port.
    let mut port_terms = Vec::new();
    let mut seen_ports = HashSet::new();
    let mut has_audio_input = false;
    let mut has_audio_output = false;
    let mut has_unrecognized_required_port = false;
    for port_term in graph.objects(&subject, LV2_PORT) {
        for item in graph.list_items(port_term) {
            if seen_ports.insert(item) {
                let mut is_audio = false;
                let mut is_input = false;
                let mut is_output = false;
                let mut has_recognized_data_type = false;
                for ty in graph.objects(item, RDF_TYPE) {
                    match ty.as_iri() {
                        Some(LV2_AUDIO_PORT) => {
                            is_audio = true;
                            has_recognized_data_type = true;
                        }
                        Some(LV2_INPUT_PORT) => is_input = true,
                        Some(LV2_OUTPUT_PORT) => is_output = true,
                        Some(LV2_CONTROL_PORT | LV2_CV_PORT | ATOM_PORT | EVENT_PORT) => {
                            has_recognized_data_type = true;
                        }
                        _ => {}
                    }
                }
                let is_optional = graph.has_triple(
                    item,
                    LV2_PORT_PROPERTY,
                    &Term::Iri(LV2_CONNECTION_OPTIONAL.into()),
                );
                has_audio_input |= is_audio && is_input;
                has_audio_output |= is_audio && is_output;
                has_unrecognized_required_port |= !has_recognized_data_type && !is_optional;
                port_terms.push(item);
            }
        }
    }
    if (!has_audio_input || !has_audio_output)
        && !((has_audio_input || has_audio_output) && has_unrecognized_required_port)
    {
        return Ok(None);
    }

    for feature in graph.objects(&subject, LV2_REQUIRED_FEATURE) {
        let feat_uri = feature
            .as_iri()
            .ok_or("lv2:requiredFeature must be an IRI")?;
        if !SUPPORTED_FEATURES.contains(&feat_uri) {
            return Err(format!("unsupported required LV2 feature: {feat_uri}"));
        }
    }

    let name = graph
        .object(&subject, DOAP_NAME)
        .and_then(Term::as_str)
        .or_else(|| graph.object(&subject, RDFS_LABEL).and_then(Term::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or(uri)
        .to_owned();

    let vendor = graph
        .object(&subject, DOAP_MAINTAINER)
        .or_else(|| graph.object(&subject, DOAP_DEVELOPER))
        .and_then(|dev| graph.object(dev, FOAF_NAME))
        .and_then(Term::as_str)
        .unwrap_or_default()
        .to_owned();

    let has_state_interface = graph.has_triple(
        &subject,
        LV2_EXTENSION_DATA,
        &Term::Iri(STATE_INTERFACE_URI.into()),
    );

    let mut ports = Vec::with_capacity(port_terms.len());
    for item in port_terms {
        ports.push(parse_port(graph, item)?);
    }

    ports.sort_by_key(|p| p.index);
    for (expected, port) in ports.iter().enumerate() {
        if port.index != expected {
            return Err(format!(
                "non-contiguous LV2 port index {} (expected {expected})",
                port.index
            ));
        }
    }

    let mut audio_inputs = 0usize;
    let mut audio_outputs = 0usize;
    let mut latency_port = None;
    for port in &ports {
        match port.kind {
            PortKind::AudioInput => audio_inputs += 1,
            PortKind::AudioOutput => audio_outputs += 1,
            PortKind::ControlOutput {
                reports_latency: true,
            } => {
                latency_port = Some(port.index);
            }
            _ => {}
        }
    }

    if audio_inputs == 0 || audio_outputs == 0 {
        return Ok(None);
    }
    if audio_inputs > 2 || audio_outputs > 2 {
        return Err(format!(
            "unsupported audio layout ({audio_inputs} in, {audio_outputs} out; only mono/stereo supported)"
        ));
    }

    Ok(Some(PluginMetadata {
        uri: uri.to_owned(),
        name,
        vendor,
        binary: binary_canon,
        ports,
        audio_inputs,
        audio_outputs,
        latency_port,
        has_state_interface,
    }))
}

fn parse_port(graph: &Graph, port: &Term) -> Result<PortMeta, String> {
    let index = graph
        .object(port, LV2_INDEX)
        .and_then(Term::as_i32)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or("port missing valid lv2:index")?;
    let symbol = graph
        .object(port, LV2_SYMBOL)
        .and_then(Term::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("port missing lv2:symbol")?
        .to_owned();

    let types: Vec<&str> = graph
        .objects(port, RDF_TYPE)
        .into_iter()
        .filter_map(Term::as_iri)
        .collect();
    let is_input = types.contains(&LV2_INPUT_PORT);
    let is_output = types.contains(&LV2_OUTPUT_PORT);
    let is_audio = types.contains(&LV2_AUDIO_PORT);
    let is_control = types.contains(&LV2_CONTROL_PORT);
    let is_optional = graph.has_triple(
        port,
        LV2_PORT_PROPERTY,
        &Term::Iri(LV2_CONNECTION_OPTIONAL.into()),
    );

    if is_audio && is_input {
        return Ok(PortMeta {
            index,
            symbol,
            kind: PortKind::AudioInput,
        });
    }
    if is_audio && is_output {
        return Ok(PortMeta {
            index,
            symbol,
            kind: PortKind::AudioOutput,
        });
    }
    if is_control && is_output {
        let reports_latency =
            graph.has_triple(
                port,
                LV2_PORT_PROPERTY,
                &Term::Iri(LV2_REPORTS_LATENCY.into()),
            ) || graph.has_triple(port, LV2_DESIGNATION, &Term::Iri(LV2_LATENCY.into()))
                || graph.has_triple(
                    port,
                    LV2_DESIGNATION,
                    &Term::Iri(LV2_REPORTS_LATENCY.into()),
                );
        return Ok(PortMeta {
            index,
            symbol,
            kind: PortKind::ControlOutput { reports_latency },
        });
    }
    if is_control && is_input {
        let name = graph
            .object(port, LV2_NAME)
            .and_then(Term::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&symbol)
            .to_owned();
        let mut min = graph
            .object(port, LV2_MINIMUM)
            .and_then(Term::as_f32)
            .unwrap_or(0.0);
        let mut max = graph
            .object(port, LV2_MAXIMUM)
            .and_then(Term::as_f32)
            .unwrap_or(1.0);
        if min > max {
            std::mem::swap(&mut min, &mut max);
        }
        let default = graph
            .object(port, LV2_DEFAULT)
            .and_then(Term::as_f32)
            .unwrap_or(min)
            .clamp(min, max);

        let props: Vec<&str> = graph
            .objects(port, LV2_PORT_PROPERTY)
            .into_iter()
            .filter_map(Term::as_iri)
            .collect();
        let toggled = props.contains(&LV2_TOGGLED);
        let integer = props.contains(&LV2_INTEGER);
        let logarithmic = props.contains(&PPROPS_LOGARITHMIC) || props.contains(&LV2_LOGARITHMIC);
        let enumeration = props.contains(&LV2_ENUMERATION);
        let hidden = props.contains(&PPROPS_NOT_ON_GUI);
        let bypass = graph.has_triple(port, LV2_DESIGNATION, &Term::Iri(LV2_ENABLED.into()))
            || props.contains(&LV2_ENABLED);
        let sample_rate = props.contains(&LV2_SAMPLE_RATE);

        let mut scale_points = Vec::new();
        for sp in graph.objects(port, LV2_SCALE_POINT) {
            if let (Some(label), Some(val)) = (
                graph.object(sp, RDFS_LABEL).and_then(Term::as_str),
                graph.object(sp, RDF_VALUE).and_then(Term::as_f32),
            ) {
                scale_points.push((label.to_owned(), val));
            }
        }
        scale_points.sort_by(|a, b| a.1.total_cmp(&b.1));

        let unit = extract_unit(graph, port);

        return Ok(PortMeta {
            index,
            symbol,
            kind: PortKind::ControlInput(ControlPortMeta {
                name,
                min,
                max,
                default,
                unit,
                toggled,
                integer,
                logarithmic,
                enumeration,
                hidden,
                bypass,
                sample_rate,
                scale_points,
            }),
        });
    }

    if is_optional {
        return Ok(PortMeta {
            index,
            symbol,
            kind: PortKind::OptionalNull,
        });
    }

    Err(format!(
        "port '{symbol}' has unsupported required port type"
    ))
}

fn extract_unit(graph: &Graph, port: &Term) -> String {
    let Some(unit) = graph.object(port, UNITS_UNIT) else {
        return String::new();
    };
    if let Some(sym) = graph.object(unit, UNITS_SYMBOL).and_then(Term::as_str) {
        return sym.to_owned();
    }
    match unit.as_iri() {
        Some("http://lv2plug.in/ns/extensions/units#db") => "dB".into(),
        Some("http://lv2plug.in/ns/extensions/units#hz") => "Hz".into(),
        Some("http://lv2plug.in/ns/extensions/units#khz") => "kHz".into(),
        Some("http://lv2plug.in/ns/extensions/units#ms") => "ms".into(),
        Some("http://lv2plug.in/ns/extensions/units#s") => "s".into(),
        Some("http://lv2plug.in/ns/extensions/units#pc") => "%".into(),
        Some("http://lv2plug.in/ns/extensions/units#semitone12TET") => "st".into(),
        Some("http://lv2plug.in/ns/extensions/units#degree") => "deg".into(),
        Some("http://lv2plug.in/ns/extensions/units#coef") => String::new(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_bundle(manifest: &str, plugin_ttl: Option<(&str, &str)>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("test.lv2");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("manifest.ttl"), manifest).unwrap();
        std::fs::write(bundle.join("test.so"), b"").unwrap();
        if let Some((name, contents)) = plugin_ttl {
            std::fs::write(bundle.join(name), contents).unwrap();
        }
        dir
    }

    #[test]
    fn ignores_vocabulary_bundles_but_reports_empty_manifests() {
        for kind in [
            "http://lv2plug.in/ns/lv2core#Specification",
            "http://www.w3.org/2002/07/owl#Ontology",
        ] {
            let dir = write_bundle(&format!("<urn:terms> a <{kind}> ."), None);
            assert!(
                load_bundle(&dir.path().join("test.lv2"))
                    .unwrap()
                    .is_empty()
            );
        }
        let dir = write_bundle("", None);
        assert!(
            load_bundle(&dir.path().join("test.lv2"))
                .unwrap_err()
                .contains("no LV2 plugins")
        );
    }

    #[test]
    fn bundle_alias_uses_the_same_base_for_relative_manifest_iris() {
        let dir = write_bundle(
            r#"@prefix lv2: <http://lv2plug.in/ns/lv2core#> .
            <#fx> a lv2:Plugin ;
                lv2:binary <test.so> ;
                lv2:port [ a lv2:AudioPort, lv2:InputPort ; lv2:index 0 ; lv2:symbol "in" ],
                         [ a lv2:AudioPort, lv2:OutputPort ; lv2:index 1 ; lv2:symbol "out" ] ."#,
            None,
        );
        let bundle = dir.path().join("test.lv2");
        let alias = dir.path().join("a.lv2");
        std::os::unix::fs::symlink(&bundle, &alias).unwrap();

        let direct = load_bundle(&bundle).unwrap();
        let via_alias = load_bundle(&alias).unwrap();
        assert_eq!(via_alias[0].uri, direct[0].uri);
        assert_eq!(via_alias[0].binary, direct[0].binary);
    }

    #[test]
    fn custom_bundle_cannot_redirect_its_binary_outside() {
        let dir = write_bundle(
            r#"@prefix lv2: <http://lv2plug.in/ns/lv2core#> .
            <urn:fx> a lv2:Plugin ; lv2:binary <link.so> ."#,
            None,
        );
        let bundle = dir.path().join("test.lv2");
        let external = dir.path().join("external.so");
        std::fs::write(&external, []).unwrap();
        std::os::unix::fs::symlink(external, bundle.join("link.so")).unwrap();
        assert!(
            load_bundle(&bundle)
                .unwrap_err()
                .contains("lv2:binary escapes")
        );
    }

    #[test]
    fn rejects_unsupported_required_feature() {
        let dir = write_bundle(
            r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix work: <http://lv2plug.in/ns/ext/worker#> .

<http://example.org/worker-fx>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:requiredFeature work:schedule ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] .
"#,
            None,
        );
        let err = load_bundle(&dir.path().join("test.lv2")).unwrap_err();
        assert!(err.contains("unsupported required LV2 feature"), "{err}");
        assert!(err.contains("worker#schedule"), "{err}");
    }

    #[test]
    fn filters_instruments_and_maps_ports() {
        let dir = write_bundle(
            r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .

<http://example.org/synth>
    a lv2:InstrumentPlugin ;
    lv2:binary <test.so> ;
    rdfs:seeAlso <fx.ttl> .

<http://example.org/fx>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    rdfs:seeAlso <fx.ttl> .
"#,
            Some((
                "fx.ttl",
                r#"
@prefix lv2:   <http://lv2plug.in/ns/lv2core#> .
@prefix doap:  <http://usefulinc.com/ns/doap#> .
@prefix units: <http://lv2plug.in/ns/extensions/units#> .
@prefix atom:  <http://lv2plug.in/ns/ext/atom#> .

<http://example.org/fx>
    doap:name "Simple FX" ;
    lv2:requiredFeature lv2:hardRTCapable ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] , [
        a lv2:ControlPort , lv2:InputPort ;
        lv2:index 2 ;
        lv2:symbol "gain" ;
        lv2:name "Gain" ;
        lv2:default 0.0 ;
        lv2:minimum -60.0 ;
        lv2:maximum 12.0 ;
        units:unit units:db ;
    ] , [
        a lv2:ControlPort , lv2:OutputPort ;
        lv2:index 3 ;
        lv2:symbol "latency" ;
        lv2:portProperty lv2:reportsLatency ;
    ] , [
        a atom:AtomPort , lv2:InputPort ;
        lv2:index 4 ;
        lv2:symbol "events" ;
        lv2:portProperty lv2:connectionOptional ;
    ] .
"#,
            )),
        );
        let plugins = load_bundle(&dir.path().join("test.lv2")).unwrap();
        assert_eq!(plugins.len(), 1);
        let meta = &plugins[0];
        assert_eq!(meta.uri, "http://example.org/fx");
        assert_eq!(meta.name, "Simple FX");
        assert_eq!(meta.audio_inputs, 1);
        assert_eq!(meta.audio_outputs, 1);
        assert_eq!(meta.latency_port, Some(3));
        assert_eq!(meta.ports.len(), 5);
        assert!(matches!(meta.ports[4].kind, PortKind::OptionalNull));
    }

    #[test]
    fn deduplicates_repeated_port_terms_and_recognizes_latency_designation_and_sample_rate() {
        let dir = write_bundle(
            r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .

<http://example.org/fx>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    rdfs:seeAlso <fx.ttl> ;
    lv2:port <http://example.org/fx#in> .
"#,
            Some((
                "fx.ttl",
                r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix rdf:  <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .

<http://example.org/fx#in>
    a lv2:AudioPort , lv2:InputPort ;
    lv2:index 0 ;
    lv2:symbol "in" .

<http://example.org/fx>
    lv2:port <http://example.org/fx#in> , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] , [
        a lv2:ControlPort , lv2:InputPort ;
        lv2:index 2 ;
        lv2:symbol "cutoff" ;
        lv2:default 0.25 ;
        lv2:minimum 0.0 ;
        lv2:maximum 0.5 ;
        lv2:portProperty lv2:sampleRate ;
        lv2:scalePoint [
            rdfs:label "Quarter" ;
            rdf:value 0.25 ;
        ] ;
    ] , [
        a lv2:ControlPort , lv2:OutputPort ;
        lv2:index 3 ;
        lv2:symbol "lat" ;
        lv2:designation lv2:latency ;
    ] .
"#,
            )),
        );
        let plugins = load_bundle(&dir.path().join("test.lv2")).unwrap();
        assert_eq!(plugins.len(), 1);
        let meta = &plugins[0];
        assert_eq!(meta.ports.len(), 4);
        assert_eq!(meta.latency_port, Some(3));
        let PortKind::ControlInput(ctrl) = &meta.ports[2].kind else {
            panic!("expected control input");
        };
        assert!(ctrl.sample_rate);
        let scaled = ctrl.scaled(48_000.0);
        assert_eq!(scaled.min, 0.0);
        assert_eq!(scaled.max, 24_000.0);
        assert_eq!(scaled.default, 12_000.0);
        assert_eq!(scaled.scale_points[0].1, 12_000.0);
    }

    #[test]
    fn rejects_distinct_port_nodes_with_duplicate_index() {
        let dir = write_bundle(
            r#"
@prefix lv2: <http://lv2plug.in/ns/lv2core#> .

<http://example.org/fx>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in1" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 0 ;
        lv2:symbol "out1" ;
    ] .
"#,
            None,
        );
        let err = load_bundle(&dir.path().join("test.lv2")).unwrap_err();
        assert!(err.contains("non-contiguous LV2 port index"), "{err}");
    }

    #[test]
    fn excludes_midi_only_and_generator_plugins_with_required_atom_ports() {
        let dir = write_bundle(
            r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix atom: <http://lv2plug.in/ns/ext/atom#> .
@prefix work: <http://lv2plug.in/ns/ext/worker#> .

<http://example.org/midi-through>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:port [
        a lv2:InputPort , atom:AtomPort ;
        lv2:index 0 ;
        lv2:symbol "events_in" ;
    ] , [
        a lv2:OutputPort , atom:AtomPort ;
        lv2:index 1 ;
        lv2:symbol "events_out" ;
    ] .

<http://example.org/synth-without-instrument-type>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:requiredFeature work:schedule ;
    lv2:port [
        a lv2:OutputPort , lv2:AudioPort ;
        lv2:index 0 ;
        lv2:symbol "out" ;
    ] , [
        a lv2:InputPort , atom:AtomPort ;
        lv2:index 1 ;
        lv2:symbol "midi_in" ;
    ] .
"#,
            None,
        );
        let plugins = load_bundle(&dir.path().join("test.lv2")).unwrap();
        assert!(plugins.is_empty(), "expected empty, got {plugins:?}");
    }

    #[test]
    fn still_rejects_audio_effect_with_required_unsupported_port_type() {
        let dir = write_bundle(
            r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix atom: <http://lv2plug.in/ns/ext/atom#> .

<http://example.org/audio-with-required-midi>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] , [
        a atom:AtomPort , lv2:InputPort ;
        lv2:index 2 ;
        lv2:symbol "events_in" ;
    ] .
"#,
            None,
        );
        let err = load_bundle(&dir.path().join("test.lv2")).unwrap_err();
        assert!(err.contains("unsupported required port type"), "{err}");
    }

    #[test]
    fn preserves_diagnostic_for_audio_plugin_with_untyped_output_port() {
        let dir = write_bundle(
            r#"
@prefix lv2: <http://lv2plug.in/ns/lv2core#> .

<http://example.org/malformed-audio-out>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
    ] , [
        a lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] .
"#,
            None,
        );
        let err = load_bundle(&dir.path().join("test.lv2")).unwrap_err();
        assert!(err.contains("unsupported required port type"), "{err}");
    }
}

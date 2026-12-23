//! Regenerates the command catalog from the public Tableau documentation.
//!
//! `cargo xtask` downloads the REST API reference, the OpenAPI document embedded in it and the
//! XML schema, combines them with `spec/commands.txt` and `spec/help.txt`, and writes:
//!
//! * `src/data/catalog.json` - every command: request, parameters, body fields, scopes and help texts
//! * `src/data/schema.json`  - the element types needed to turn XML responses into JSON
//! * `spec/documented.txt`   - every documented request, used by the coverage test
//!
//! It fails when a documented method has no command or a URI cannot be resolved, so a new API
//! version shows up as an error rather than as a silent gap.
//!
//! `cargo xtask dist` builds the archive for distribution instead.

mod dist;
mod docs;
mod emit;
mod help;
mod licenses;
mod mapping;
mod openapi;
mod template;
mod xsd;

use std::{fs, path::Path, path::PathBuf, process::ExitCode};

pub const API_VERSION: &str = "3.30";
const REFERENCE: &str = "https://help.tableau.com/current/api/rest_api/en-us/REST/";

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let given = |arg: &str| std::env::args().any(|a| a == arg);
    match if given("dist") { dist::run(root) } else { run(root, given("--refresh")) } {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(root: &Path, refresh: bool) -> Result<()> {
    let cache = Cache { dir: root.join("target/spec-cache"), refresh };

    let reference = cache.get(&format!("{REFERENCE}rest_api_ref.htm"))?;
    let methods = docs::methods(&reference);
    let mut pages = Vec::new();
    for page in docs::category_pages(&reference) {
        // The reference links to a few pages that do not exist; those are skipped.
        if let Ok(html) = cache.get(&format!("{REFERENCE}{page}")) {
            pages.push((page, html));
        }
    }
    let details = cache.get(&format!("{REFERENCE}TAG/index.html"))?;
    let openapi = openapi::Spec::from_page(&details)?;
    let schema = xsd::Schema::parse(
        &cache.get(&format!("https://help.tableau.com/samples/en-us/rest_api/ts-api_{}.xsd", API_VERSION.replace('.', "_")))?,
    )?;
    let mapping = mapping::parse(&fs::read_to_string(root.join("spec/commands.txt"))?)?;

    let help = help::Help::parse(&fs::read_to_string(root.join("spec/help.txt"))?)?;

    let out = emit::build(&methods, &pages, &openapi, &schema, &mapping, &help)?;
    fs::create_dir_all(root.join("src/data"))?;
    fs::write(root.join("src/data/catalog.json"), serde_json::to_string_pretty(&out.catalog)? + "\n")?;
    fs::write(root.join("src/data/schema.json"), serde_json::to_string(&schema.to_json())? + "\n")?;
    fs::write(root.join("spec/documented.txt"), out.documented)?;
    println!("{} documented methods -> {} commands", methods.len(), out.commands);
    Ok(())
}

struct Cache {
    dir: PathBuf,
    refresh: bool,
}

impl Cache {
    fn get(&self, url: &str) -> Result<String> {
        let name: String = url.chars().skip(8).map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' }).collect();
        let path = self.dir.join(name);
        if !self.refresh && path.exists() {
            return Ok(fs::read_to_string(path)?);
        }
        let config = ureq::Agent::config_builder();
        #[cfg(windows)]
        let config = config.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        let agent: ureq::Agent = config.build().into();
        let mut res = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
        let text = res.body_mut().with_config().limit(64 << 20).read_to_string()?;
        fs::create_dir_all(&self.dir)?;
        fs::write(path, &text)?;
        Ok(text)
    }
}

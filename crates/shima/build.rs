include!("../../build/winres.rs");

fn main() {
    // Package identity from the sparse package in package/content/AppxManifest.xml (Identity
    // Name, Publisher and Application Id must match exactly). Without that package registered,
    // Windows ignores this element and the exe runs without identity.
    embed_windows_resources(
        r#"  <msix xmlns="urn:schemas-microsoft-com:msix.v1" publisher="CN=Shima Dev (rauldev-yoru)"
        packageName="Shima.Identity" applicationId="Shima"/>"#,
    );
}

include!("../../build/winres.rs");

fn main() {
    // Package identity from the sparse package in package/content/AppxManifest.xml (Identity
    // Name, Publisher and Application Id must match exactly). Without that package registered,
    // Windows ignores this element and the exe runs without identity.
    // Common Controls 6: LoadIconMetric (the tray icon) exists only there; without this
    // dependency the loader binds the v5 comctl32 and the exe would not start.
    embed_windows_resources(
        r#"  <msix xmlns="urn:schemas-microsoft-com:msix.v1" publisher="CN=Shima Dev (rauldev-yoru)"
        packageName="Shima.Identity" applicationId="Shima"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>"#,
        // 1: the island (Explorer's exe icon, the tray); 2: with the dot of a waiting crit alert.
        &[("1", "assets/shima.ico"), ("2", "assets/shima-alert.ico")],
    );
}

//! Authenticode signing argument builders (signtool.exe).

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignKind {
    Exe,
    Dll,
    Driver,
}

/// Build signtool sign arguments for one artifact.
/// SHA-256 digest, RFC3161 timestamp, optional PFX or cert thumbprint.
pub fn sign_args(
    path: &Path,
    kind: SignKind,
    pfx: Option<&Path>,
    thumbprint: Option<&str>,
    timestamp_url: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "sign".into(),
        "/fd".into(),
        "SHA256".into(),
        "/tr".into(),
        timestamp_url.to_string(),
        "/td".into(),
        "SHA256".into(),
    ];
    if let Some(pfx) = pfx {
        args.push("/f".into());
        args.push(pfx.display().to_string());
    } else if let Some(tp) = thumbprint {
        args.push("/sha1".into());
        args.push(tp.to_string());
    }
    if let SignKind::Driver = kind {
        // Drivers use the Microsoft attestation / WHQL endpoint in production.
        // Callers substitute the timestamp URL for the cross-sign server.
    }
    args.push(path.display().to_string());
    args
}

/// Build signtool verify arguments (SHA-256, default policy).
pub fn verify_args(path: &Path, kind: SignKind) -> Vec<String> {
    let mut args: Vec<String> = vec!["verify".into(), "/pa".into(), "/v".into()];
    if kind == SignKind::Driver {
        args.push("/kp".into());
    }
    args.push(path.display().to_string());
    args
}

/// PowerShell body for creating a self-signed code-signing cert for local
/// install testing (current user store; no admin needed).
pub fn test_cert_script() -> &'static str {
    r#"$ErrorActionPreference = 'Stop'
$subject = 'CN=MyDLM Local Test Signing'
$cert = Get-ChildItem Cert:\CurrentUser\My |
    Where-Object { $_.Subject -eq $subject } |
    Select-Object -First 1
if (-not $cert) {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject -CertStoreLocation Cert:\CurrentUser\My -KeyUsage DigitalSignature -NotAfter (Get-Date).AddYears(2)
}
$thumb = $cert.Thumbprint
foreach ($storeName in @('TrustedPublisher', 'Root')) {
    $store = New-Object System.Security.Cryptography.X509Certificates.X509Store($storeName, 'CurrentUser')
    $store.Open('ReadWrite')
    $existing = $store.Certificates | Where-Object { $_.Thumbprint -eq $thumb }
    if (-not $existing) {
        $store.Add([System.Security.Cryptography.X509Certificates.X509Certificate2]::new($cert.RawData))
    }
    $store.Close()
}
Write-Output $thumb
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_args_cover_pfx_and_thumbprint() {
        let p = Path::new("C:\\build\\mydlm-app.exe");
        let args = sign_args(p, SignKind::Exe, Some(Path::new("cert.pfx")), None, "http://ts.example");
        assert_eq!(args[0], "sign");
        assert!(args.contains(&"SHA256".to_string()));
        assert!(args.contains(&"/f".to_string()));
        assert!(args.contains(&"cert.pfx".to_string()));
        assert_eq!(args.last().unwrap(), "C:\\build\\mydlm-app.exe");

        let args = sign_args(p, SignKind::Dll, None, Some("ABCD1234"), "http://ts.example");
        assert!(args.contains(&"/sha1".to_string()));
        assert!(args.contains(&"ABCD1234".to_string()));
        assert!(!args.contains(&"/f".to_string()));
        assert!(!args.contains(&"/p".to_string()));

        let v = verify_args(Path::new("driver.sys"), SignKind::Driver);
        assert_eq!(&v[..2], &["verify".to_string(), "/pa".to_string()]);
        assert!(v.contains(&"/kp".to_string()));
        assert!(test_cert_script().contains("New-SelfSignedCertificate"));
    }
}

import com.android.apksig.ApkSigner;
import com.android.apksig.ApkVerifier;
import java.io.File;
import java.io.FileInputStream;
import java.nio.file.Files;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.cert.X509Certificate;
import java.util.List;

/** Aufruf: Sign eingabe.apk ausgabe.apk schluessel.p12 passwortdatei */
public class Sign {
    public static void main(String[] a) throws Exception {
        char[] pw = Files.readString(new File(a[3]).toPath()).trim().toCharArray();
        KeyStore ks = KeyStore.getInstance("PKCS12");
        try (FileInputStream in = new FileInputStream(a[2])) {
            ks.load(in, pw);
        }
        ApkSigner.SignerConfig signer = new ApkSigner.SignerConfig.Builder(
                "raku", (PrivateKey) ks.getKey("raku", pw), List.of((X509Certificate) ks.getCertificate("raku"))).build();
        new ApkSigner.Builder(List.of(signer))
                .setInputApk(new File(a[0])).setOutputApk(new File(a[1])).setMinSdkVersion(26)
                .setV1SigningEnabled(false).setV2SigningEnabled(true).setV3SigningEnabled(true)
                .setAlignmentPreserved(false).build().sign();
        ApkVerifier.Result r = new ApkVerifier.Builder(new File(a[1])).build().verify();
        if (!r.isVerified()) throw new IllegalStateException("Signatur ungültig: " + r.getErrors());
        System.out.println("Signatur OK");
    }
}

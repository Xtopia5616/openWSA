package org.openwsa.sigprobe;

import android.app.Activity;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.PermissionInfo;
import android.content.pm.Signature;
import android.content.pm.SigningInfo;
import android.os.Bundle;
import android.util.Log;
import android.widget.TextView;

import java.security.MessageDigest;

/**
 * 签名伪造范围的验收探针（第四、五批验收清单第 13、14 项）。
 *
 * <p>对 {@code com.google.android.gms}（microG 的 GmsCore）、{@code com.android.vending}
 * （FakeStore）与自身各打印三组 SHA-256：
 *
 * <ul>
 *   <li>{@code sig}：{@code PackageInfo.signatures}，也就是旧接口返回的证书。补丁生效时
 *       这里是包自己声明的 {@code fake-signature}；</li>
 *   <li>{@code signer}：{@code PackageInfo.signingInfo}，补丁刻意不动它，应始终是磁盘上
 *       的真实证书；</li>
 *   <li>{@code fake}：包元数据里 {@code fake-signature} 声明的证书，用来核对
 *       {@code sig} 是否真的换成它。</li>
 * </ul>
 *
 * <p>本应用自己也在清单里声明了同一个 {@code fake-signature} 元数据与
 * {@code android.permission.FAKE_PACKAGE_SIGNATURE} 权限。它不是系统特权应用，所以
 * {@code sig} 必须仍是它自己的调试证书——这条就是“补丁只对 microG 生效”的反证。
 *
 * <p>结果同时写 logcat（tag {@code OpenWSASig}）与界面，便于用 logcat 或截图取证。
 */
public class SigProbe extends Activity {
    private static final String TAG = "OpenWSASig";

    private static final String[] TARGETS = {
        "com.google.android.gms",
        "com.android.vending",
        "com.google.android.gsf",
        "org.openwsa.sigprobe",
    };

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        TextView view = new TextView(this);
        setContentView(view);

        StringBuilder text = new StringBuilder();
        text.append("FAKE_PACKAGE_SIGNATURE permission: ")
                .append(permissionProtectionLevel()).append('\n');
        for (String target : TARGETS) {
            text.append(report(target)).append('\n');
        }
        view.setText(text);
        Log.i(TAG, "SIGPROBE_DONE");
    }

    private String permissionProtectionLevel() {
        try {
            PermissionInfo info = getPackageManager()
                    .getPermissionInfo("android.permission.FAKE_PACKAGE_SIGNATURE", 0);
            return "level=0x" + Integer.toHexString(info.protectionLevel);
        } catch (Exception e) {
            return "missing (" + e + ")";
        }
    }

    private String report(String pkg) {
        PackageManager pm = getPackageManager();
        String legacy = "<none>";
        String signer = "<none>";
        String fake = "<none>";
        try {
            PackageInfo info = pm.getPackageInfo(
                    pkg, PackageManager.GET_SIGNATURES | PackageManager.GET_META_DATA);
            if (info.signatures != null && info.signatures.length > 0) {
                legacy = sha256(info.signatures[0]);
            }
            if (info.applicationInfo != null && info.applicationInfo.metaData != null) {
                Object value = info.applicationInfo.metaData.get("fake-signature");
                if (value != null) {
                    fake = sha256(new Signature(String.valueOf(value)));
                }
            }
        } catch (Exception e) {
            legacy = "ERR:" + e.getClass().getSimpleName() + ":" + e.getMessage();
        }
        try {
            PackageInfo info = pm.getPackageInfo(
                    pkg, PackageManager.GET_SIGNING_CERTIFICATES);
            SigningInfo signing = info.signingInfo;
            if (signing != null) {
                Signature[] signers = signing.hasMultipleSigners()
                        ? signing.getApkContentsSigners()
                        : signing.getSigningCertificateHistory();
                if (signers != null && signers.length > 0) {
                    signer = sha256(signers[0]);
                    if (signers.length > 1) {
                        signer += "+" + (signers.length - 1);
                    }
                }
            }
        } catch (Exception e) {
            signer = "ERR:" + e.getClass().getSimpleName() + ":" + e.getMessage();
        }
        if (!legacy.startsWith("ERR") && legacy.equals(fake)) {
            legacy += " (=fake)";
        }
        String line = "PKG " + pkg + " sig=" + legacy + " signer=" + signer + " fake=" + fake;
        Log.i(TAG, line);
        return line;
    }

    private static String sha256(Signature signature) {
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] hash = digest.digest(signature.toByteArray());
            StringBuilder hex = new StringBuilder(hash.length * 2);
            for (byte b : hash) {
                hex.append(Character.forDigit((b >> 4) & 0xf, 16))
                        .append(Character.forDigit(b & 0xf, 16));
            }
            return hex.toString();
        } catch (Exception e) {
            return "ERR:sha256:" + e;
        }
    }
}

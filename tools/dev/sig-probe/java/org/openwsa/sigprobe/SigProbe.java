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
 * 签名伪造范围的验收探针（第四、五批验收清单第 13、14 项，以及第 15 项的前提）。
 *
 * <p>对 {@code com.google.android.gms}（microG 的 GmsCore）、{@code com.android.vending}
 * （FakeStore）、{@code com.google.android.gsf} 与自身各打印以下 SHA-256：
 *
 * <ul>
 *   <li>{@code legacy}：{@code PackageInfo.signatures}，旧接口返回的证书；</li>
 *   <li>{@code signing}：{@code PackageInfo.signingInfo} 的证书链（单签名者是
 *       {@code getSigningCertificateHistory()}，多签名者是 {@code getApkContentsSigners()}）；</li>
 *   <li>{@code fake}：包元数据里 {@code fake-signature} 声明的证书。</li>
 * </ul>
 *
 * <p>补丁生效时 microG 两个包的 {@code legacy} 与 {@code signing} 都必须等于 {@code fake}：
 * microG 0.3.18 的自检把两个接口的摘要分别与 Google 证书比较，缺一个就判“签名伪造”不通过。
 * 补丁不生效时两者都应是磁盘上的真实证书。
 *
 * <p>本应用自己也在清单里声明了 {@code fake-signature} 元数据与
 * {@code android.permission.FAKE_PACKAGE_SIGNATURE} 权限。它不是系统特权应用，所以两个字段
 * 必须仍是它自己的调试证书——这条就是“补丁只对 microG 生效”的反证。
 *
 * <p>结果同时写 logcat（tag {@code OpenWSASig}）与界面，便于用 logcat 或截图取证。
 */
public class SigProbe extends Activity {
    private static final String TAG = "OpenWSASig";

    /** 这三个包的 legacy 与 signing 都必须是 fake-signature 声明的证书。 */
    private static final String[] SPOOFED = {
        "com.google.android.gms",
        "com.android.vending",
        "com.google.android.gsf",
    };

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
        String legacy = "none";
        String signing = "none";
        String fake = "none";
        boolean multi = false;
        boolean past = false;
        String error = null;
        try {
            PackageInfo info = pm.getPackageInfo(pkg, PackageManager.GET_SIGNATURES
                    | PackageManager.GET_SIGNING_CERTIFICATES | PackageManager.GET_META_DATA);
            if (info.signatures != null && info.signatures.length > 0) {
                legacy = sha256(info.signatures[0]);
            }
            SigningInfo signingInfo = info.signingInfo;
            if (signingInfo != null) {
                multi = signingInfo.hasMultipleSigners();
                past = signingInfo.hasPastSigningCertificates();
                Signature[] signers = multi
                        ? signingInfo.getApkContentsSigners()
                        : signingInfo.getSigningCertificateHistory();
                if (signers != null && signers.length > 0) {
                    signing = sha256(signers[0]);
                    if (signers.length > 1) {
                        signing += "+" + (signers.length - 1);
                    }
                }
            }
            if (info.applicationInfo != null && info.applicationInfo.metaData != null) {
                Object value = info.applicationInfo.metaData.get("fake-signature");
                if (value != null) {
                    fake = sha256(new Signature(String.valueOf(value)));
                }
            }
        } catch (PackageManager.NameNotFoundException e) {
            // gsf 不一定编入镜像；缺它不算失败，其余包缺失要显式报出来。
            error = "com.google.android.gsf".equals(pkg) ? "SKIP" : "MISSING";
        } catch (Exception e) {
            error = "ERR:" + e.getClass().getSimpleName() + ":" + e.getMessage();
        }

        String verdict;
        if (error != null) {
            verdict = error;
        } else if (isSpoofedTarget(pkg)) {
            // microG 的包：两个接口都必须是声明的假证书，且没有多签名/轮换历史。
            boolean ok = legacy.equals(fake) && signing.equals(fake) && !multi && !past;
            verdict = ok ? "OK" : "MISMATCH";
        } else {
            // 探针自己：两个接口都必须仍是真实证书，不能被补丁碰到。
            boolean ok = legacy.equals(signing) && !legacy.equals(fake);
            verdict = ok ? "OK" : "MISMATCH";
        }

        String line = "PKG " + pkg + " verdict=" + verdict
                + " legacy=" + legacy + " signing=" + signing
                + " multi=" + multi + " past=" + past + " fake=" + fake;
        Log.i(TAG, line);
        return line;
    }

    private static boolean isSpoofedTarget(String pkg) {
        for (String spoofed : SPOOFED) {
            if (spoofed.equals(pkg)) {
                return true;
            }
        }
        return false;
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

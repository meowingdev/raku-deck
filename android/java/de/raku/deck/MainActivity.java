package de.raku.deck;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.Settings;
import android.view.Display;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.TextView;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONObject;

/** Vollbild-Hülle um die mitgelieferte Oberfläche. Die Daten kommen per WebSocket vom PC. */
public class MainActivity extends Activity {
    private static final int SCAN = 1, ALLOW_INSTALL = 2;
    private WebView web;
    /** Gescannter Link, bis die Seite ihn annehmen kann. */
    private String pending;
    private boolean loaded;
    /** Adresse des PCs, solange Android nach der Erlaubnis zum Installieren fragt. */
    private String updateFrom;
    private final Updater.Listener updates = (state, detail) -> runOnUiThread(() -> {
        if (web != null && loaded) web.evaluateJavascript("updateState(" + JSONObject.quote(state) + "," + JSONObject.quote(detail) + ")", null);
    });

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        WindowManager.LayoutParams lp = getWindow().getAttributes();
        if (Build.VERSION.SDK_INT >= 28) {
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        }
        lp.preferredDisplayModeId = fastestMode();
        getWindow().setAttributes(lp);

        try {
            web = new WebView(this);
        } catch (RuntimeException e) {
            // WebView fehlt, ist deaktiviert oder wird gerade aktualisiert.
            TextView text = new TextView(this);
            text.setText(R.string.no_webview);
            text.setTextSize(20);
            text.setGravity(Gravity.CENTER);
            setContentView(text);
            return;
        }
        web.setBackgroundColor(Color.BLACK);
        web.setOverScrollMode(View.OVER_SCROLL_NEVER);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setTextZoom(100);
        s.setMediaPlaybackRequiresUserGesture(false); // Hintergrundvideo, ohne Ton
        web.addJavascriptInterface(new Bridge(), "RakuApp");
        web.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) {
                return true; // Fremde Seiten dürfen nie an die Bridge kommen.
            }

            @Override
            public void onPageFinished(WebView v, String url) {
                loaded = true;
                deliver();
            }

            @Override
            public boolean onRenderProcessGone(WebView v, RenderProcessGoneDetail d) {
                recreate();
                return true;
            }
        });
        Updater.listener = updates;
        setContentView(web);
        web.loadUrl("file:///android_asset/index.html");
    }

    /** Höchste Bildrate bei gleicher Auflösung, z. B. 120 Hz. */
    private int fastestMode() {
        Display display = getWindowManager().getDefaultDisplay();
        Display.Mode best = display.getMode();
        for (Display.Mode m : display.getSupportedModes()) {
            if (m.getPhysicalWidth() == best.getPhysicalWidth() && m.getPhysicalHeight() == best.getPhysicalHeight()
                    && m.getRefreshRate() > best.getRefreshRate()) {
                best = m;
            }
        }
        return best.getModeId();
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (!focus) return;
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            WindowInsetsController c = getWindow().getInsetsController();
            if (c == null) return;
            c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            c.hide(WindowInsets.Type.systemBars());
        } else {
            getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    | View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        }
    }

    @Override
    protected void onPause() {
        if (web != null) web.onPause();
        super.onPause();
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (web != null) web.onResume();
    }

    @Override
    protected void onDestroy() {
        if (Updater.listener == updates) Updater.listener = null;
        if (web != null) web.destroy();
        super.onDestroy();
    }

    /** Zurück legt die App nur weg; aus Versehen beenden wäre im Stream lästig. */
    @Override
    public void onBackPressed() {
        moveTaskToBack(true);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request == SCAN && result == RESULT_OK && data != null) {
            pending = data.getStringExtra("text");
            deliver();
        }
        if (request == ALLOW_INSTALL && updateFrom != null) {
            if (getPackageManager().canRequestPackageInstalls()) Updater.start(this, updateFrom);
            else updates.onUpdate("permission", "");
            updateFrom = null;
        }
    }

    private void update(String host) {
        if (getPackageManager().canRequestPackageInstalls()) {
            Updater.start(this, host);
            return;
        }
        updateFrom = host;
        try {
            startActivityForResult(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:" + getPackageName())), ALLOW_INSTALL);
        } catch (ActivityNotFoundException e) {
            updateFrom = null;
            updates.onUpdate("permission", "");
        }
    }

    /** UDP-Broadcast an Port 7271, 1,5 s lang Antworten sammeln. Jeder PC höchstens einmal. */
    private static JSONArray search() {
        JSONArray out = new JSONArray();
        byte[] ask = "RAKU-DECK?".getBytes(StandardCharsets.US_ASCII);
        try (DatagramSocket sock = new DatagramSocket()) {
            sock.setBroadcast(true);
            sock.setSoTimeout(250);
            for (InetAddress to : broadcasts()) {
                try {
                    sock.send(new DatagramPacket(ask, ask.length, to, 7271));
                } catch (Exception ignored) {
                    // Ein Netz ohne Broadcast: die anderen versuchen
                }
            }
            Set<String> seen = new HashSet<>();
            byte[] buf = new byte[512];
            long end = android.os.SystemClock.elapsedRealtime() + 1500;
            while (android.os.SystemClock.elapsedRealtime() < end) {
                DatagramPacket p = new DatagramPacket(buf, buf.length);
                try {
                    sock.receive(p);
                    JSONObject pc = new JSONObject(new String(p.getData(), 0, p.getLength(), StandardCharsets.UTF_8));
                    String ip = p.getAddress().getHostAddress();
                    if (!"raku-deck".equals(pc.optString("app")) || !seen.add(ip)) continue;
                    pc.put("ip", ip);
                    out.put(pc);
                } catch (SocketTimeoutException ignored) {
                    // weiter warten bis zum Ende
                } catch (Exception ignored) {
                    // fremdes Paket
                }
            }
        } catch (Exception ignored) {
            // kein Netz: leere Liste
        }
        return out;
    }

    /** 255.255.255.255 und die Broadcast-Adresse jedes aktiven Netzes (manche Router lassen nur die durch). */
    private static List<InetAddress> broadcasts() {
        List<InetAddress> out = new ArrayList<>();
        try {
            out.add(InetAddress.getByName("255.255.255.255"));
            for (NetworkInterface n : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                if (!n.isUp() || n.isLoopback()) continue;
                for (InterfaceAddress a : n.getInterfaceAddresses()) {
                    if (a.getBroadcast() != null) out.add(a.getBroadcast());
                }
            }
        } catch (Exception ignored) {
            // dann eben nur der allgemeine Broadcast
        }
        return out;
    }

    private void deliver() {
        if (!loaded || pending == null) return;
        web.evaluateJavascript("paired(" + JSONObject.quote(pending) + ")", null);
        pending = null;
    }

    private class Bridge {
        @JavascriptInterface
        public void scan() {
            runOnUiThread(() -> startActivityForResult(new Intent(MainActivity.this, ScanActivity.class), SCAN));
        }

        /** Sprache der Oberfläche, damit der Scanner dieselbe spricht. */
        @JavascriptInterface
        public void language(String code) {
            getSharedPreferences("app", MODE_PRIVATE).edit().putString("lang", code).apply();
        }

        /** versionCode der installierten App */
        @JavascriptInterface
        public int version() {
            try {
                return getPackageManager().getPackageInfo(getPackageName(), 0).versionCode;
            } catch (PackageManager.NameNotFoundException e) {
                return 0;
            }
        }

        /** Neue Version vom PC laden und installieren. */
        @JavascriptInterface
        public void update(String host) {
            runOnUiThread(() -> MainActivity.this.update(host));
        }

        /** Bildschirm anlassen, solange die App offen ist */
        @JavascriptInterface
        public void awake(boolean on) {
            runOnUiThread(() -> {
                if (on) getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            });
        }

        /** Sucht PCs mit Raku Deck im WLAN und ruft danach found([...]) in der Seite auf. */
        @JavascriptInterface
        public void discover() {
            new Thread(() -> {
                String js = "found(" + search() + ")";
                web.post(() -> web.evaluateJavascript(js, null));
            }).start();
        }

        /** Name des Geräts, so wie er in den Android-Einstellungen steht. */
        @JavascriptInterface
        public String deviceName() {
            String name = Settings.Global.getString(getContentResolver(), "device_name");
            return name != null && !name.isEmpty() ? name : Build.MANUFACTURER + " " + Build.MODEL;
        }

        @JavascriptInterface
        public void haptic(boolean strong) {
            web.post(() -> web.performHapticFeedback(
                    strong ? HapticFeedbackConstants.VIRTUAL_KEY : HapticFeedbackConstants.CLOCK_TICK));
        }
    }
}

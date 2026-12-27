package de.raku.deck;

import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.os.Build;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Lädt das APK vom PC und übergibt es dem Android-Installer. Der nimmt es nur an, wenn es
 * dieses Paket ist und dieselbe Signatur trägt; die Leitung selbst muss also nicht sicher sein.
 */
final class Updater {
    interface Listener {
        void onUpdate(String state, String detail);
    }

    private static final long MAX_SIZE = 100L << 20;
    private static final AtomicBoolean busy = new AtomicBoolean();
    static volatile Listener listener;

    private Updater() {}

    static void report(String state, String detail) {
        Listener l = listener;
        if (l != null) l.onUpdate(state, detail);
    }

    static void start(Context context, String host) {
        Context app = context.getApplicationContext();
        if (!busy.compareAndSet(false, true)) return;
        new Thread(() -> {
            try {
                install(app, host);
            } catch (IOException | RuntimeException e) {
                report("failed", String.valueOf(e.getMessage()));
            } finally {
                busy.set(false);
            }
        }, "update").start();
    }

    private static void install(Context app, String host) throws IOException {
        report("loading", "0");
        PackageInstaller installer = app.getPackageManager().getPackageInstaller();
        // Reste abgebrochener Versuche belegen sonst Speicher.
        for (PackageInstaller.SessionInfo old : installer.getMySessions()) {
            try {
                installer.abandonSession(old.getSessionId());
            } catch (RuntimeException ignored) {
                // Schon abgeschlossen
            }
        }
        PackageInstaller.SessionParams params =
                new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(app.getPackageName());
        int id = installer.createSession(params);
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try {
                download(session, host);
                Intent back = new Intent(app, UpdateReceiver.class);
                // Der Installer trägt sein Ergebnis ein, deshalb veränderbar.
                int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
                session.commit(PendingIntent.getBroadcast(app, id, back, flags).getIntentSender());
            } catch (IOException | RuntimeException e) {
                session.abandon();
                throw e;
            }
        }
    }

    private static void download(PackageInstaller.Session session, String host) throws IOException {
        HttpURLConnection c = (HttpURLConnection) new URL("http://" + host + "/raku-deck.apk").openConnection();
        c.setConnectTimeout(5000);
        c.setReadTimeout(15000);
        c.setInstanceFollowRedirects(false);
        try {
            if (c.getResponseCode() != 200) throw new IOException("HTTP " + c.getResponseCode());
            long size = c.getContentLengthLong(), done = 0, shown = 0;
            if (size <= 0 || size > MAX_SIZE) throw new IOException("Content-Length " + size);
            try (InputStream in = c.getInputStream(); OutputStream file = session.openWrite("raku-deck.apk", 0, size)) {
                byte[] part = new byte[1 << 16];
                for (int n; (n = in.read(part)) > 0; ) {
                    file.write(part, 0, n);
                    done += n;
                    long percent = done * 100 / size;
                    if (percent != shown) report("loading", String.valueOf(shown = percent));
                }
                if (done != size) throw new IOException(done + " / " + size);
                session.fsync(file);
            }
        } finally {
            c.disconnect();
        }
    }
}

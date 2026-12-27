package de.raku.deck;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;

/** Antwort des Android-Installers auf Updater. Nicht exportiert: Nur das System erreicht ihn. */
public class UpdateReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent ask = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (ask == null) {
                Updater.report("failed", "");
                return;
            }
            Updater.report("confirm", "");
            context.startActivity(ask.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } else if (status == PackageInstaller.STATUS_FAILURE_ABORTED) {
            Updater.report("cancelled", "");
        } else if (status != PackageInstaller.STATUS_SUCCESS) {
            // Bei Erfolg beendet Android die alte App, da gibt es nichts mehr zu melden.
            String why = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
            Updater.report("failed", why == null ? "" : why);
        }
    }
}

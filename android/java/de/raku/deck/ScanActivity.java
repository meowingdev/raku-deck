package de.raku.deck;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Color;
import android.hardware.Camera;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.view.Gravity;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import com.google.zxing.BinaryBitmap;
import com.google.zxing.PlanarYUVLuminanceSource;
import com.google.zxing.ReaderException;
import com.google.zxing.common.HybridBinarizer;
import com.google.zxing.qrcode.QRCodeReader;
import java.util.List;
import java.util.Locale;

/** Liest den Verbindungs-QR-Code. Die alte Camera-API reicht dafür und läuft auf allen Geräten. */
@SuppressWarnings("deprecation")
public class ScanActivity extends Activity implements SurfaceHolder.Callback, Camera.PreviewCallback {
    private Camera camera;
    private Camera.Size size;
    private int facing, sensor;
    private SurfaceView preview;
    private FrameLayout root;
    private TextView hint;
    private HandlerThread thread;
    private Handler decoder;
    private boolean surfaceReady;

    @Override
    protected void attachBaseContext(Context base) {
        String lang = base.getSharedPreferences("app", MODE_PRIVATE).getString("lang", null);
        if (lang != null) {
            Configuration c = new Configuration(base.getResources().getConfiguration());
            c.setLocale(Locale.forLanguageTag(lang));
            base = base.createConfigurationContext(c);
        }
        super.attachBaseContext(base);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        preview = new SurfaceView(this);
        preview.getHolder().addCallback(this);
        root.addView(preview, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));

        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setBackgroundColor(0xE6000000);
        int p = Math.round(20 * getResources().getDisplayMetrics().density);
        bar.setPadding(p, p, p, p);
        bar.setOnApplyWindowInsetsListener((v, in) -> {
            v.setPadding(p + in.getSystemWindowInsetLeft(), p, p + in.getSystemWindowInsetRight(), p + in.getSystemWindowInsetBottom());
            return in;
        });
        hint = new TextView(this);
        hint.setText(R.string.hint);
        hint.setTextColor(Color.WHITE);
        hint.setTextSize(17);
        bar.addView(hint, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        Button cancel = new Button(this);
        cancel.setText(R.string.cancel);
        cancel.setAllCaps(false);
        cancel.setOnClickListener(v -> finish());
        bar.addView(cancel);
        root.addView(bar, new FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM));
        root.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            if (r - l != or - ol || b - t != ob - ot) v.post(this::fit);
        });
        setContentView(root);

        thread = new HandlerThread("qr");
        thread.start();
        decoder = new Handler(thread.getLooper());
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.CAMERA}, 1);
        }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] names, int[] results) {
        if (results.length == 0) return; // Nachfrage abgebrochen, etwa durch Drehen
        if (results[0] == PackageManager.PERMISSION_GRANTED) open();
        else hint.setText(R.string.no_permission);
    }

    private void open() {
        if (camera != null || !surfaceReady
                || checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) return;
        try {
            int id = 0;
            Camera.CameraInfo info = new Camera.CameraInfo();
            for (int i = 0; i < Camera.getNumberOfCameras(); i++) {
                Camera.getCameraInfo(i, info);
                if (info.facing == Camera.CameraInfo.CAMERA_FACING_BACK) {
                    id = i;
                    break;
                }
            }
            Camera.getCameraInfo(id, info);
            facing = info.facing;
            sensor = info.orientation;
            camera = Camera.open(id);
            Camera.Parameters params = camera.getParameters();
            size = params.getPreviewSize();
            for (Camera.Size s : params.getSupportedPreviewSizes()) {
                if (Math.abs(s.width * s.height - 1280 * 720) < Math.abs(size.width * size.height - 1280 * 720)) size = s;
            }
            params.setPreviewSize(size.width, size.height);
            List<String> focus = params.getSupportedFocusModes();
            if (focus != null && focus.contains(Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE)) {
                params.setFocusMode(Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE);
            }
            camera.setParameters(params);
            camera.setPreviewDisplay(preview.getHolder());
            fit();
            camera.startPreview();
            hint.setText(R.string.hint);
            camera.setOneShotPreviewCallback(this);
        } catch (Exception e) {
            close();
            hint.setText(R.string.camera_failed);
        }
    }

    /** Dreht das Bild passend zum Gerät und füllt die Fläche ohne Verzerrung. */
    private void fit() {
        if (camera == null) return;
        int turn = 0;
        switch (getWindowManager().getDefaultDisplay().getRotation()) {
            case Surface.ROTATION_90: turn = 90; break;
            case Surface.ROTATION_180: turn = 180; break;
            case Surface.ROTATION_270: turn = 270; break;
            default: break;
        }
        int angle = facing == Camera.CameraInfo.CAMERA_FACING_FRONT
                ? (360 - (sensor + turn) % 360) % 360 : (sensor - turn + 360) % 360;
        camera.setDisplayOrientation(angle);
        boolean upright = angle % 180 != 0;
        float w = upright ? size.height : size.width, h = upright ? size.width : size.height;
        float scale = Math.max(root.getWidth() / w, root.getHeight() / h);
        preview.setLayoutParams(new FrameLayout.LayoutParams(Math.round(w * scale), Math.round(h * scale), Gravity.CENTER));
    }

    private void close() {
        if (camera == null) return;
        camera.setOneShotPreviewCallback(null);
        camera.stopPreview();
        camera.release();
        camera = null;
    }

    /** Immer nur ein Bild gleichzeitig; das nächste wird erst nach dem Auswerten angefordert. */
    @Override
    public void onPreviewFrame(byte[] data, Camera source) {
        int w = size.width, h = size.height;
        decoder.post(() -> {
            String text = decode(data, w, h);
            runOnUiThread(() -> {
                if (camera == null) return;
                if (text == null) {
                    camera.setOneShotPreviewCallback(this);
                } else if (text.matches("http://[^/]+/#[0-9a-f]{32}")) {
                    setResult(RESULT_OK, new Intent().putExtra("text", text));
                    finish();
                } else {
                    hint.setText(R.string.wrong_code);
                    camera.setOneShotPreviewCallback(this);
                }
            });
        });
    }

    private static String decode(byte[] yuv, int w, int h) {
        PlanarYUVLuminanceSource src = new PlanarYUVLuminanceSource(yuv, w, h, 0, 0, w, h, false);
        for (boolean inverted : new boolean[] {false, true}) {
            try {
                return new QRCodeReader().decode(new BinaryBitmap(
                        new HybridBinarizer(inverted ? src.invert() : src))).getText();
            } catch (ReaderException | RuntimeException e) {
                // Kein Code im Bild, weiter mit dem nächsten.
            }
        }
        return null;
    }

    @Override
    public void surfaceCreated(SurfaceHolder h) {
        surfaceReady = true;
        open();
    }

    @Override
    public void surfaceChanged(SurfaceHolder h, int format, int w, int ht) {}

    @Override
    public void surfaceDestroyed(SurfaceHolder h) {
        surfaceReady = false;
        close();
    }

    @Override
    protected void onDestroy() {
        thread.quitSafely();
        super.onDestroy();
    }
}

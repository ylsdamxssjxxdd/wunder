package dev.wunder.android;

import android.app.NativeActivity;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.KeyEvent;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

/**
 * NativeActivity plus the channels that the native shell cannot own.
 *
 * <p>The workspace picker and the legacy save dialog are started with
 * {@code startActivityForResult}; android.app.NativeActivity has no hook for
 * the reply, so this thin subclass forwards it to {@link UiBridge}. It also
 * owns the Back key: the shell closes its own pages first and exits only after
 * a second Back on the chat root, so Back must reach Rust instead of finishing
 * the activity.
 */
public class WunderActivity extends NativeActivity {
    private static final String TAG = "WunderBack";

    static {
        // Slint's Android backend renders through Skia, so libwunder_android.so
        // needs the NDK's libc++ runtime. Load the APK copy explicitly before
        // NativeActivity loads the native shell: the emulator's system libc++
        // is older and does not provide std::__ndk1::__hash_memory.
        System.loadLibrary("c++_shared");
    }

    // Kept as Object so class loading on API 26-32 never resolves the
    // API 33+ callback type. Casts only happen inside the guarded path.
    private Object backCallback;
    private Object backDispatcher;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        UiBridge.attach(this);
        // Install before any UI work: a failure in the first frame should still
        // leave a report behind. The handler only appends a file and then
        // delegates, so the platform's own crash flow is unchanged.
        CrashHandler.install(this);
        // MediaProjection consent is delivered to this activity; keep the
        // bridge's weak activity reference fresh across recreations.
        ScreenCaptureBridge.attach(this);
        // Persisted JobScheduler work is the reliable wake on Android 12+;
        // scheduling on every launch also repairs a job cleared by an OEM.
        WunderCronJobService.schedule(this);
        // A cold start from a share sheet carries the payload on the launch
        // intent. A recreated activity (saved state) must not replay a share
        // the engine already consumed.
        if (savedInstanceState == null) {
            IntentBridge.handleIntent(this, getIntent());
        }
        registerBackCallback();
        applyLightSystemBars();
        // The native window helper may install its own system-ui flags while
        // the first frame is created; reapply once that work has settled.
        getWindow().getDecorView().post(this::applyLightSystemBars);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        // WunderActivity is singleTask, so a second share or VIEW link lands
        // here instead of creating a new activity (and a second engine view).
        IntentBridge.handleIntent(this, intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        // 前台资格随 onResume 转移，重建时旧窗口的渲染 tick 从此不能再取键。
        UiBridge.onHostResume(this);
        registerBackCallback();
        applyLightSystemBars();
        ScreenCaptureBridge.attach(this);
    }

    @Override
    protected void onPause() {
        // A toast raised just before the user left must not be waiting when
        // the window comes back; the engine is process-scoped.
        UiBridge.onHostPause(this);
        super.onPause();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            registerBackCallback();
            applyLightSystemBars();
        }
    }

    /**
     * The app paints its own surface edge-to-edge, so the system bars follow
     * the active palette (dark icons on the light workbench, light icons on
     * deep-sea). The appearance itself lives in {@link UiBridge} because the
     * shell can change the palette at runtime.
     */
    private void applyLightSystemBars() {
        UiBridge.applySystemBarAppearance(this);
    }

    private void registerBackCallback() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            return;
        }
        OnBackInvokedDispatcher dispatcher = getOnBackInvokedDispatcher();
        if (dispatcher == null || (dispatcher == backDispatcher && backCallback != null)) {
            return;
        }
        unregisterBackCallback();
        OnBackInvokedCallback callback = UiBridge::requestBack;
        try {
            // The IME receives system Back first while visible. The activity
            // owns one callback per window for navigation beneath it.
            dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
            backDispatcher = dispatcher;
            backCallback = callback;
        } catch (RuntimeException error) {
            Log.w(TAG, "could not register window Back callback", error);
        }
    }

    private void unregisterBackCallback() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            try {
                ((OnBackInvokedDispatcher) backDispatcher)
                        .unregisterOnBackInvokedCallback((OnBackInvokedCallback) backCallback);
            } catch (RuntimeException error) {
                Log.w(TAG, "window Back callback already detached", error);
            }
            backCallback = null;
            backDispatcher = null;
        }
    }

    @Override
    protected void onDestroy() {
        unregisterBackCallback();
        UiBridge.detach(this);
        super.onDestroy();
    }

    @SuppressWarnings("deprecation")
    @Override
    public void onBackPressed() {
        UiBridge.requestBack();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        // Legacy path on API 26-32 (and hardware keyboards on newer
        // versions). Consume both actions so the framework never finishes the
        // activity on its own; the Rust shell decides what Back means.
        if (event.getKeyCode() == KeyEvent.KEYCODE_BACK) {
            if (event.getAction() == KeyEvent.ACTION_UP && event.getRepeatCount() == 0) {
                UiBridge.requestBack();
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (!ScreenCaptureBridge.handleActivityResult(this, requestCode, resultCode, data)) {
            UiBridge.handleActivityResult(this, requestCode, resultCode, data);
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        UiBridge.handlePermissionResult(requestCode, grantResults);
    }
}

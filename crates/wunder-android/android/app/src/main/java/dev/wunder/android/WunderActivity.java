package dev.wunder.android;

import android.app.NativeActivity;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.KeyEvent;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.util.concurrent.atomic.AtomicBoolean;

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

    private final BackNavigation navigation = new BackNavigation();
    private final AtomicBoolean paused = new AtomicBoolean();
    private volatile int foregroundEpoch;
    private volatile Runnable installInputView;

    // The helper is constructed *inside* AndroidPlatform::new, before Slint
    // publishes its event-loop proxy. Never dispatch insets during that gap.
    public void prepareSlintView(Runnable installer) {
        installInputView = installer;
    }

    // JNI: called on this window's native thread after android::init succeeds.
    public void onSlintReady() {
        runOnUiThread(() -> {
            Runnable installer = installInputView;
            installInputView = null;
            if (installer != null && !isDestroyed() && !isFinishing()) {
                installer.run();
            }
        });
    }

    // Kept as Object so class loading on API 26-32 never resolves the
    // API 33+ callback type. Casts only happen inside the guarded path.
    private Object backCallback;
    private Object backDispatcher;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        // NativeActivity starts Rust inside super.onCreate. Capture failures
        // loading either library, not just errors after the first frame.
        CrashHandler.install(this);
        System.loadLibrary("c++_shared");
        super.onCreate(savedInstanceState);
        UiBridge.attach(this);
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
        navigation.reset();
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
        foregroundEpoch++;
        navigation.reset();
        paused.set(true);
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
        OnBackInvokedCallback callback = this::requestBack;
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
        installInputView = null;
        UiBridge.detach(this);
        super.onDestroy();
    }

    // JNI and framework callbacks must identify the *originating* Activity.
    // Checking only that some window is resumed lets an old render tick drain
    // a replacement's queue or finish it. Recheck after crossing threads.
    public void requestBack() {
        int epoch = foregroundEpoch;
        runOnUiThread(() -> {
            if (epoch == foregroundEpoch && UiBridge.ownsForeground(this)) {
                navigation.request(this);
            }
        });
    }

    public int takeBackRequests() {
        return UiBridge.ownsForeground(this) ? navigation.drain() : 0;
    }

    public boolean takeHostPause() {
        return paused.getAndSet(false);
    }

    public void finishFromBack() {
        int epoch = foregroundEpoch;
        runOnUiThread(() -> {
            if (epoch == foregroundEpoch && UiBridge.ownsForeground(this)) {
                finish();
            }
        });
    }

    @SuppressWarnings("deprecation")
    @Override
    public void onBackPressed() {
        requestBack();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        // Legacy path on API 26-32 (and hardware keyboards on newer
        // versions). Consume both actions so the framework never finishes the
        // activity on its own; the Rust shell decides what Back means.
        if (event.getKeyCode() == KeyEvent.KEYCODE_BACK) {
            if (event.getAction() == KeyEvent.ACTION_UP && !event.isCanceled() && event.getRepeatCount() == 0) {
                requestBack();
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

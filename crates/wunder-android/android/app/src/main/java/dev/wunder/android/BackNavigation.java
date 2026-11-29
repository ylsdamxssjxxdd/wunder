package dev.wunder.android;

import android.app.Activity;
import android.graphics.Rect;
import android.os.Build;
import android.os.SystemClock;
import android.view.View;
import android.view.WindowInsets;

/** Resolves one Back against the visible window before queuing Slint navigation. */
public final class BackNavigation {
    private static int pending;
    private static long lastPress = -40;

    private BackNavigation() {}

    // Called on the Android UI thread, including native key events posted by UiBridge.
    static synchronized void request(Activity activity) {
        long now = SystemClock.uptimeMillis();
        if (now - lastPress < 40) {
            return;
        }
        lastPress = now;
        View decor = activity.getWindow().getDecorView();
        WindowInsets insets = decor.getRootWindowInsets();
        boolean imeVisible = false;
        if (insets != null) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                imeVisible = insets.isVisible(WindowInsets.Type.ime());
            } else {
                Rect visible = new Rect();
                decor.getWindowVisibleDisplayFrame(visible);
                int[] location = new int[2];
                decor.getLocationOnScreen(location);
                imeVisible = legacyImeBottom(location[1] + decor.getHeight(), visible.bottom,
                        insets.getStableInsetBottom()) > 0;
            }
        }
        if (imeVisible) {
            UiBridge.hideKeyboard();
        } else {
            pending = Math.min(pending + 1, 8);
        }
    }

    /** Pre-API 30 visible frames include the navigation bar even with the IME closed. */
    public static int legacyImeBottom(int windowBottom, int visibleBottom, int systemBottom) {
        int obscured = windowBottom - visibleBottom;
        return obscured > systemBottom ? obscured : 0;
    }

    static synchronized int drain() {
        int count = pending;
        pending = 0;
        return count;
    }

    static synchronized void reset() {
        pending = 0;
        lastPress = -40;
    }
}

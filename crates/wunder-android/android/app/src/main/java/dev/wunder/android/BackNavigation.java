package dev.wunder.android;

import android.app.Activity;
import android.graphics.Rect;
import android.os.Build;
import android.os.SystemClock;
import android.view.View;
import android.view.WindowInsets;

/** Resolves one Back against the visible window before queuing Slint navigation. */
public final class BackNavigation {
    /** 尚未被引擎取走的按键上限。一次返回只该推进一层界面。 */
    private static final int MAX_PENDING = 3;
    /**
     * 积压超过这个时间就不再回放。宿主缺失、窗口在后台或渲染 tick 停摆时按键
     * 会攒下来，恢复瞬间照单全收会一脚连退几页甚至直接退出；双击退出的判定
     * 窗口是 2s，比它更早的按键已经不代表用户此刻的意图。
     */
    private static final long STALE_MS = 2000;
    /** 收键动画的时长上限：这段时间内仍报 IME 可见属于正常过渡。 */
    private static final long IME_HIDE_GRACE_MS = 400;
    private static int pending;
    private static long pendingSince;
    private static long lastPress = -40;
    /** 是否已经替用户请过一次收键盘，以及请求时间。 */
    private static boolean imeHideRequested;
    private static long imeHideAt;

    private BackNavigation() {}

    /**
     * Called on the Android UI thread, including native key events posted by UiBridge.
     *
     * @return 1 已记账、2 已交给软键盘、0 与上一次按键重复（丢弃）
     */
    static synchronized int request(Activity activity) {
        long now = SystemClock.uptimeMillis();
        if (now - lastPress < 40) {
            return 0;
        }
        lastPress = now;
        // 只有本窗口持有焦点时，系统报的 IME 可见性才属于它；对话框或分屏里
        // 别的窗口报“键盘可见”时据此吞掉返回键，返回就整体失效了。
        if (activity.hasWindowFocus() && imeVisible(activity)) {
            if (!imeHideRequested) {
                if (UiBridge.hideKeyboard()) {
                    imeHideRequested = true;
                    imeHideAt = now;
                    return 2;
                }
            } else if (now - imeHideAt < IME_HIDE_GRACE_MS) {
                // 收键动画没走完，这一次按键仍然是用来收键盘的。
                return 2;
            }
            // 已经请过收键却还报可见：当残留状态处理。有些 ROM 在键盘收起后
            // 一直报 IME 可见，若继续据此吞键，返回会永久失灵；此时把这次返回
            // 算作页面导航，键盘由页面切换自身带走。
        } else {
            imeHideRequested = false;
        }
        if (pending == 0) {
            pendingSince = now;
        }
        pending = Math.min(pending + 1, MAX_PENDING);
        return 1;
    }

    private static boolean imeVisible(Activity activity) {
        View decor = activity.getWindow().getDecorView();
        WindowInsets insets = decor.getRootWindowInsets();
        if (insets == null) {
            return false;
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return insets.isVisible(WindowInsets.Type.ime());
        }
        Rect visible = new Rect();
        decor.getWindowVisibleDisplayFrame(visible);
        int[] location = new int[2];
        decor.getLocationOnScreen(location);
        return legacyImeBottom(location[1] + decor.getHeight(), visible.bottom,
                systemBarBottom(activity, insets)) > 0;
    }

    /**
     * 键盘之外被系统栏占掉的高度。`getStableInsetBottom` 是 API 29 才有的方法，
     * 在更老的设备上直接调用会抛 NoSuchMethodError（一按返回就崩），所以老系统
     * 按资源里的导航栏高度兜底。
     */
    private static int systemBarBottom(Activity activity, WindowInsets insets) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return insets.getStableInsetBottom();
        }
        int id = activity.getResources().getIdentifier("navigation_bar_height", "dimen", "android");
        return id > 0 ? activity.getResources().getDimensionPixelSize(id) : 0;
    }

    /** Pre-API 30 visible frames include the navigation bar even with the IME closed. */
    public static int legacyImeBottom(int windowBottom, int visibleBottom, int systemBottom) {
        int obscured = windowBottom - visibleBottom;
        return obscured > systemBottom ? obscured : 0;
    }

    static synchronized int drain() {
        int count = pending;
        pending = 0;
        if (count > 0 && SystemClock.uptimeMillis() - pendingSince > STALE_MS) {
            return 0;
        }
        return count;
    }

    static synchronized void reset() {
        pending = 0;
        pendingSince = 0;
        lastPress = -40;
        imeHideRequested = false;
        imeHideAt = 0;
    }
}

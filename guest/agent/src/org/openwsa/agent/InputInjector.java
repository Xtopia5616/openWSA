package org.openwsa.agent;

import android.content.Context;
import android.hardware.input.InputManager;
import android.os.SystemClock;
import android.util.Log;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.lang.reflect.Method;

/**
 * Injects pointer, wheel and key events into one virtual display.
 *
 * <p>{@code InputManager.injectInputEvent} and {@code InputEvent.setDisplayId} are system APIs, not
 * part of the public SDK, so they are reached reflectively. The agent is platform-signed, and
 * {@code ApplicationInfo.isAllowedToUseHiddenApis()} exempts platform-signed apps, so no hidden-API
 * denial applies.
 */
final class InputInjector {
    private static final String TAG = Agent.TAG;
    private static final int INJECT_MODE_ASYNC = 0;

    private final InputManager inputManager;
    private final Method injectInputEvent;
    private final Method setDisplayId;
    private boolean injectionFailed;

    private long downTime;
    private boolean pressed;

    InputInjector(Context ctx) throws ReflectiveOperationException {
        inputManager = ctx.getSystemService(InputManager.class);
        if (inputManager == null) {
            throw new IllegalStateException("input service unavailable");
        }
        injectInputEvent = InputManager.class.getMethod(
                "injectInputEvent", InputEvent.class, int.class);
        setDisplayId = InputEvent.class.getMethod("setDisplayId", int.class);
    }

    synchronized void pointer(int displayId, String action, float x, float y) {
        long now = SystemClock.uptimeMillis();
        int maskedAction;
        switch (action) {
            case "down":
                downTime = now;
                pressed = true;
                maskedAction = MotionEvent.ACTION_DOWN;
                break;
            case "move":
                if (!pressed) {
                    return;
                }
                maskedAction = MotionEvent.ACTION_MOVE;
                break;
            case "up":
                if (!pressed) {
                    return;
                }
                pressed = false;
                maskedAction = MotionEvent.ACTION_UP;
                break;
            default:
                return;
        }
        // 触摸源的事件不按鼠标键位表达按下状态，buttonState 保持 0。
        MotionEvent event = obtain(now, maskedAction, x, y, InputDevice.SOURCE_TOUCHSCREEN, 0, 0f,
                MotionEvent.TOOL_TYPE_FINGER);
        inject(displayId, event, true);
    }

    synchronized void wheel(int displayId, float x, float y, int delta) {
        long now = SystemClock.uptimeMillis();
        // 滚轮由 InputDispatcher 投给光标下的窗口：这块显示上没有 hover 位置时直接丢弃
        // SCROLL。先发一条 HOVER_MOVE 把光标放过去，再发滚轮。
        MotionEvent hover = obtain(now, MotionEvent.ACTION_HOVER_MOVE, x, y,
                InputDevice.SOURCE_MOUSE, 0, 0f, MotionEvent.TOOL_TYPE_MOUSE);
        inject(displayId, hover, true);
        MotionEvent event = obtain(now, MotionEvent.ACTION_SCROLL, x, y,
                InputDevice.SOURCE_MOUSE, 0, -delta / 120f, MotionEvent.TOOL_TYPE_MOUSE);
        inject(displayId, event, true);
    }

    synchronized void key(int displayId, int keycode, boolean down) {
        long now = SystemClock.uptimeMillis();
        KeyEvent event = new KeyEvent(now, now,
                down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, keycode, 0);
        inject(displayId, event, false);
    }

    private MotionEvent obtain(long eventTime, int action, float x, float y, int source,
            int buttonState, float vscroll, int toolType) {
        MotionEvent.PointerProperties properties = new MotionEvent.PointerProperties();
        properties.id = 0;
        properties.toolType = toolType;
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.x = x;
        coords.y = y;
        coords.pressure = 1f;
        coords.size = 1f;
        if (vscroll != 0f) {
            coords.setAxisValue(MotionEvent.AXIS_VSCROLL, vscroll);
        }
        MotionEvent.PointerProperties[] propertiesArray = { properties };
        MotionEvent.PointerCoords[] coordsArray = { coords };
        // 悬停事件没有按住动作，downTime 用事件时刻，避免传给系统一个 0。
        long eventDownTime = downTime > 0 ? downTime : eventTime;
        // 公开重载把 displayId 固定为 0；随后用反射改成目标虚拟显示。
        return MotionEvent.obtain(eventDownTime, eventTime, action, 1, propertiesArray, coordsArray,
                0, buttonState, 1f, 1f, 0, 0, source, 0);
    }

    private void inject(int displayId, InputEvent event, boolean recycle) {
        try {
            setDisplayId.invoke(event, displayId);
            Object result = injectInputEvent.invoke(inputManager, event, INJECT_MODE_ASYNC);
            if (Boolean.FALSE.equals(result) && !injectionFailed) {
                injectionFailed = true;
                Agent.log("warn", "injectInputEvent returned false (INJECT_EVENTS denied?)");
            }
        } catch (ReflectiveOperationException e) {
            if (!injectionFailed) {
                injectionFailed = true;
                Log.w(TAG, "input injection unavailable", e);
                Agent.log("warn", "input injection unavailable: " + e);
            }
        } finally {
            if (recycle && event instanceof MotionEvent) {
                ((MotionEvent) event).recycle();
            }
        }
    }
}

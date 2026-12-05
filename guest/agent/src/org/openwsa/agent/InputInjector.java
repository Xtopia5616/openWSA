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
 * <p>{@code InputManager.injectInputEvent}, {@code InputEvent.setDisplayId} and
 * {@code MotionEvent.setActionButton} are system APIs, not part of the public SDK, so they are
 * reached reflectively. The agent is platform-signed, and
 * {@code ApplicationInfo.isAllowedToUseHiddenApis()} exempts platform-signed apps, so no hidden-API
 * denial applies.
 *
 * <p>Left clicks stay on the touchscreen path (best compatibility with touch-first apps).
 * Right/middle/side buttons use a mouse-source event sequence: the first button press produces
 * {@code ACTION_DOWN}, every press {@code ACTION_BUTTON_PRESS}, every release
 * {@code ACTION_BUTTON_RELEASE}, and the last release {@code ACTION_UP}. Chrome and other apps
 * that implement context menus rely on this order.
 */
final class InputInjector {
    private static final String TAG = Agent.TAG;
    private static final int INJECT_MODE_ASYNC = 0;
    private static final int WHEEL_DELTA = 120;

    private final InputManager inputManager;
    private final Method injectInputEvent;
    private final Method setDisplayId;
    private final Method setActionButton;
    private boolean injectionFailed;

    private long downTime;
    private boolean pressed;
    /** Right/middle/side buttons currently held; the left button is tracked by {@link #pressed}. */
    private int mouseButtons;
    private long mouseDownTime;

    InputInjector(Context ctx) throws ReflectiveOperationException {
        inputManager = ctx.getSystemService(InputManager.class);
        if (inputManager == null) {
            throw new IllegalStateException("input service unavailable");
        }
        injectInputEvent = InputManager.class.getMethod(
                "injectInputEvent", InputEvent.class, int.class);
        setDisplayId = InputEvent.class.getMethod("setDisplayId", int.class);
        setActionButton = actionButtonMethod();
    }

    private static Method actionButtonMethod() {
        try {
            return MotionEvent.class.getMethod("setActionButton", int.class);
        } catch (NoSuchMethodException e) {
            // ACTION_BUTTON_PRESS/RELEASE 仍能发出去，只是 getActionButton() 读不到具体按键。
            Log.w(TAG, "MotionEvent.setActionButton unavailable", e);
            return null;
        }
    }

    synchronized void pointer(int displayId, String action, float x, float y, int button,
            int buttons) {
        long now = SystemClock.uptimeMillis();
        // Left stays touch; right/middle/side buttons are mouse events.
        int mouseState = buttons & ~MotionEvent.BUTTON_PRIMARY;
        switch (action) {
            case "hover":
                inject(displayId, hoverEvent(now, x, y, mouseState), true);
                return;
            case "down":
                if (button == MotionEvent.BUTTON_PRIMARY) {
                    downTime = now;
                    pressed = true;
                    inject(displayId, touchEvent(now, now, MotionEvent.ACTION_DOWN, x, y), true);
                } else {
                    mouseDown(displayId, now, x, y, button, mouseState);
                }
                return;
            case "move":
                if (mouseState != 0) {
                    inject(displayId, mouseEvent(now, now, MotionEvent.ACTION_MOVE, x, y,
                            mouseState, 0), true);
                } else if (pressed) {
                    inject(displayId, touchEvent(downTime, now, MotionEvent.ACTION_MOVE, x, y),
                            true);
                }
                return;
            case "up":
                if (button == MotionEvent.BUTTON_PRIMARY) {
                    if (!pressed) {
                        return;
                    }
                    pressed = false;
                    inject(displayId, touchEvent(downTime, now, MotionEvent.ACTION_UP, x, y),
                            true);
                } else {
                    mouseUp(displayId, now, x, y, button, mouseState);
                }
                return;
            default:
                return;
        }
    }

    private void mouseDown(int displayId, long now, float x, float y, int button,
            int mouseState) {
        if (mouseButtons == 0) {
            mouseDownTime = now;
        }
        mouseButtons = mouseState;
        // InputDispatcher routes button presses and scrolls to the hovered window. Put the cursor
        // at the click point first so a right click does not land on a stale location.
        inject(displayId, hoverEvent(now, x, y, mouseButtons), true);
        if (mouseButtons == button) {
            // First button pressed: the window needs ACTION_DOWN before ACTION_BUTTON_PRESS.
            inject(displayId, mouseEvent(mouseDownTime, now, MotionEvent.ACTION_DOWN, x, y,
                    mouseButtons, 0), true);
        }
        inject(displayId, mouseEvent(mouseDownTime, now, MotionEvent.ACTION_BUTTON_PRESS, x, y,
                mouseButtons, button), true);
    }

    private void mouseUp(int displayId, long now, float x, float y, int button,
            int mouseState) {
        mouseButtons = mouseState;
        inject(displayId, mouseEvent(mouseDownTime, now, MotionEvent.ACTION_BUTTON_RELEASE, x, y,
                mouseButtons, button), true);
        if (mouseButtons == 0) {
            inject(displayId, mouseEvent(mouseDownTime, now, MotionEvent.ACTION_UP, x, y,
                    0, 0), true);
        }
    }

    synchronized void wheel(int displayId, float x, float y, int delta, boolean horizontal) {
        long now = SystemClock.uptimeMillis();
        inject(displayId, hoverEvent(now, x, y, mouseButtons), true);
        // Windows 的正 delta 是“远离用户 = 向上/向右”，Android 的 AXIS_VSCROLL/HSCROLL
        // 正方向也是向上/向右，符号直接对应，不再取反。
        float amount = delta / (float) WHEEL_DELTA;
        MotionEvent event = scrollEvent(now, x, y, mouseButtons,
                horizontal ? 0f : amount, horizontal ? amount : 0f);
        inject(displayId, event, true);
    }

    synchronized void key(int displayId, int keycode, boolean down) {
        long now = SystemClock.uptimeMillis();
        KeyEvent event = new KeyEvent(now, now,
                down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, keycode, 0);
        inject(displayId, event, false);
    }

    private MotionEvent hoverEvent(long eventTime, float x, float y, int buttonState) {
        return mouseEvent(eventTime, eventTime, MotionEvent.ACTION_HOVER_MOVE, x, y,
                buttonState, 0);
    }

    private MotionEvent touchEvent(long eventDownTime, long eventTime, int action, float x,
            float y) {
        // 触摸源的事件不按鼠标键位表达按下状态，buttonState 保持 0。
        return obtain(eventDownTime, eventTime, action, x, y, InputDevice.SOURCE_TOUCHSCREEN,
                0, 0, 0f, 0f, MotionEvent.TOOL_TYPE_FINGER);
    }

    private MotionEvent mouseEvent(long eventDownTime, long eventTime, int action, float x,
            float y, int buttonState, int actionButton) {
        return obtain(eventDownTime, eventTime, action, x, y, InputDevice.SOURCE_MOUSE,
                buttonState, actionButton, 0f, 0f, MotionEvent.TOOL_TYPE_MOUSE);
    }

    private MotionEvent scrollEvent(long eventTime, float x, float y, int buttonState,
            float vscroll, float hscroll) {
        return obtain(eventTime, eventTime, MotionEvent.ACTION_SCROLL, x, y,
                InputDevice.SOURCE_MOUSE, buttonState, 0, vscroll, hscroll,
                MotionEvent.TOOL_TYPE_MOUSE);
    }

    private MotionEvent obtain(long eventDownTime, long eventTime, int action, float x, float y,
            int source, int buttonState, int actionButton, float vscroll, float hscroll,
            int toolType) {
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
        if (hscroll != 0f) {
            coords.setAxisValue(MotionEvent.AXIS_HSCROLL, hscroll);
        }
        MotionEvent.PointerProperties[] propertiesArray = { properties };
        MotionEvent.PointerCoords[] coordsArray = { coords };
        // 悬停/滚轮没有按住动作，downTime 用事件时刻，避免传给系统一个 0 或上一次点击的时刻。
        long downTime = eventDownTime > 0 ? eventDownTime : eventTime;
        MotionEvent event = MotionEvent.obtain(downTime, eventTime, action, 1, propertiesArray,
                coordsArray, 0, buttonState, 1f, 1f, 0, 0, source, 0);
        if (actionButton != 0 && setActionButton != null) {
            try {
                setActionButton.invoke(event, actionButton);
            } catch (ReflectiveOperationException e) {
                if (!injectionFailed) {
                    injectionFailed = true;
                    Log.w(TAG, "setActionButton unavailable", e);
                    Agent.log("warn", "setActionButton unavailable: " + e);
                }
            }
        }
        return event;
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

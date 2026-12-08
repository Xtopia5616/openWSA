package org.openwsa.agent;

import java.lang.reflect.Method;

/** Reflection access to android.os.SystemProperties (hidden API; the agent is a priv-app). */
final class Props {
    private static Method getMethod;
    private static Method setMethod;

    private Props() {}

    static synchronized String get(String key) {
        return get(key, "");
    }

    static synchronized String get(String key, String def) {
        try {
            if (getMethod == null) {
                Class<?> c = Class.forName("android.os.SystemProperties");
                getMethod = c.getMethod("get", String.class, String.class);
            }
            return (String) getMethod.invoke(null, key, def);
        } catch (ReflectiveOperationException | RuntimeException e) {
            return def;
        }
    }

    static synchronized boolean set(String key, String value) {
        try {
            if (setMethod == null) {
                Class<?> c = Class.forName("android.os.SystemProperties");
                setMethod = c.getMethod("set", String.class, String.class);
            }
            setMethod.invoke(null, key, value);
            return true;
        } catch (ReflectiveOperationException | RuntimeException e) {
            return false;
        }
    }
}

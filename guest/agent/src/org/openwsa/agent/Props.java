package org.openwsa.agent;

import java.lang.reflect.Method;

/** Reflection access to android.os.SystemProperties (hidden API; the agent is a priv-app). */
final class Props {
    private static Method getMethod;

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
}

package org.openwsa.agent;

import android.content.Context;
import android.location.Location;
import android.location.LocationManager;
import android.location.provider.ProviderProperties;
import android.os.Build;
import android.os.SystemClock;

/** Injects host GPS coordinates into Android's LocationManager test provider. */
final class LocationBridge {
    private static final String PROVIDER = LocationManager.GPS_PROVIDER;

    private final LocationManager lm;
    private boolean registered;

    LocationBridge(Context ctx) {
        this.lm = ctx.getSystemService(LocationManager.class);
    }

    synchronized String update(
            double lat, double lon, double alt, float accuracy, float speed, float bearing) {
        if (lm == null) {
            return "location_service_unavailable";
        }
        try {
            if (!registered) {
                try {
                    lm.removeTestProvider(PROVIDER);
                } catch (IllegalArgumentException | SecurityException ignored) {
                }
                ProviderProperties props = new ProviderProperties.Builder()
                        .setHasAltitudeSupport(true)
                        .setHasSpeedSupport(true)
                        .setHasBearingSupport(true)
                        .setPowerUsage(ProviderProperties.POWER_USAGE_LOW)
                        .setAccuracy(ProviderProperties.ACCURACY_FINE)
                        .build();
                lm.addTestProvider(PROVIDER, props);
                lm.setTestProviderEnabled(PROVIDER, true);
                registered = true;
            }
            Location loc = new Location(PROVIDER);
            loc.setLatitude(lat);
            loc.setLongitude(lon);
            loc.setAltitude(alt);
            loc.setAccuracy(accuracy > 0f ? accuracy : 5.0f);
            loc.setSpeed(Math.max(0f, speed));
            loc.setBearing(bearing);
            loc.setTime(System.currentTimeMillis());
            loc.setElapsedRealtimeNanos(SystemClock.elapsedRealtimeNanos());
            if (Build.VERSION.SDK_INT >= 33) {
                loc.setElapsedRealtimeUncertaintyNanos(1_000_000.0);
            }
            lm.setTestProviderLocation(PROVIDER, loc);
            Agent.log("info", String.format("location updated: %.6f,%.6f (acc=%.1fm)",
                    lat, lon, loc.getAccuracy()));
            return null;
        } catch (SecurityException e) {
            return "location_mock_denied:" + e.getMessage();
        } catch (IllegalArgumentException | IllegalStateException e) {
            return "location_update_failed:" + e.getMessage();
        }
    }

    synchronized String clear() {
        if (lm == null || !registered) {
            return null;
        }
        try {
            lm.setTestProviderEnabled(PROVIDER, false);
            lm.removeTestProvider(PROVIDER);
            registered = false;
            return null;
        } catch (SecurityException e) {
            return "location_clear_denied:" + e.getMessage();
        } catch (IllegalArgumentException ignored) {
            registered = false;
            return null;
        }
    }
}

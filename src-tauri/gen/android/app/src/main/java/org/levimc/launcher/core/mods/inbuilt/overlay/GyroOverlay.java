package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class GyroOverlay extends BaseOverlayButton implements SensorEventListener {
    public GyroOverlay(android.app.Activity activity) { super(activity); }
    protected String getModId() {
        return null;
    }

    protected int getIconResource() {
        return 0;
    }

    public void show(int startX, int startY) {
    }

    public void initializeForKeyboard() {
    }

    protected void onButtonClick() {
    }

    protected void onButtonPressEnd() {
    }

    public void setRuntimeActive(boolean active) {
    }

    public void onSensorChanged(SensorEvent event) {
    }

    public void onAccuracyChanged(Sensor sensor, int accuracy) {
    }

    public void hide() {
    }

    public void applyConfigurationChanges() {
    }

    public boolean isActive() {
        return false;
    }

    public boolean isInitialized() {
        return false;
    }

    public void toggleGyro() {
    }
}

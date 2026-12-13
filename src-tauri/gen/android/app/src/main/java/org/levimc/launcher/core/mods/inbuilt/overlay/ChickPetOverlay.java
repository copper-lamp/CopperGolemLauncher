package org.levimc.launcher.core.mods.inbuilt.overlay;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ChickPetOverlay {
    public void show() {
    }

    public void setVisibility(int visibility) {
    }

    public void setRuntimeActive(boolean active) {
    }

    public void hide() {
    }


        public static enum State {
        IDLE, WALKING, SLEEPING, RUNNING;
    }
}
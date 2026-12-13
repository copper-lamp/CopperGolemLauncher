package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.widget.CompoundButton;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ModMenuToggle  {
}

//! Lua actions (Phase 4): user-supplied `.lua` file defining
//! `actions.<name> = function() ... end`, invoked from the command
//! palette. The `pibble` global exposes a small callback API into the
//! workspace. This is trusted user config code (same trust as a shell
//! rc file) — NOT a security sandbox: stdlib globals io/os/debug/package
//! are removed, but do not load untrusted Lua.

use super::Workspace;
use gtk4::glib::subclass::prelude::*;
use mlua::prelude::*;
use std::rc::Rc;

pub struct LuaActions {
    lua: Lua,
    names: Vec<String>,
}

fn err<T>(r: mlua::Result<T>, ctx: &str) -> Result<T, String> {
    r.map_err(|e| format!("{ctx}: {e}"))
}

impl LuaActions {
    pub fn names(&self) -> &[String] {
        &self.names
    }

    #[allow(private_interfaces)]
    pub fn load(path: &str, ws: &Rc<Workspace>) -> Result<Self, String> {
        let src =
            std::fs::read_to_string(path).map_err(|e| format!("read lua actions {path}: {e}"))?;
        Self::load_from_str(&src, ws)
    }

    #[allow(private_interfaces)]
    pub fn load_from_str(src: &str, ws: &Rc<Workspace>) -> Result<Self, String> {
        let lua = Lua::new();
        // Defence in depth for config code; NOT a security boundary.
        for global in ["io", "os", "debug", "package"] {
            let _ = lua.globals().set(global, mlua::Value::Nil);
        }
        let pibble = err(lua.create_table(), "lua table")?;

        let w = Rc::clone(ws);
        let f = err(
            lua.create_function(move |_, _: ()| {
                w.new_tab(None);
                Ok(())
            }),
            "lua new_tab",
        )?;
        err(pibble.set("new_tab", f), "lua new_tab set")?;

        let w = Rc::clone(ws);
        let f = err(
            lua.create_function(move |_, _: ()| {
                w.close_current_tab();
                Ok(())
            }),
            "lua close_tab",
        )?;
        err(pibble.set("close_tab", f), "lua close_tab set")?;

        let w = Rc::clone(ws);
        let f = err(
            lua.create_function(move |_, vertical: bool| {
                w.toggle_split(if vertical {
                    gtk4::Orientation::Vertical
                } else {
                    gtk4::Orientation::Horizontal
                });
                Ok(())
            }),
            "lua split",
        )?;
        err(pibble.set("split", f), "lua split set")?;

        let w = Rc::clone(ws);
        let f = err(
            lua.create_function(move |_, text: String| {
                if let Some(term) = w.focused_terminal() {
                    term.imp().write_input(text.as_bytes());
                }
                Ok(())
            }),
            "lua type",
        )?;
        err(pibble.set("type", f), "lua type set")?;

        let w = Rc::clone(ws);
        let f = err(
            lua.create_function(move |_, backwards: bool| {
                w.goto_command(backwards);
                Ok(())
            }),
            "lua goto_command",
        )?;
        err(pibble.set("goto_command", f), "lua goto_command set")?;

        let w = Rc::clone(ws);
        let f = err(
            lua.create_function(move |_, needle: String| {
                if let Some(term) = w.focused_terminal() {
                    term.imp().find_next(&needle, false);
                }
                Ok(())
            }),
            "lua find",
        )?;
        err(pibble.set("find", f), "lua find set")?;

        err(lua.globals().set("pibble", pibble), "lua globals")?;
        err(
            lua.globals()
                .set("actions", err(lua.create_table(), "lua actions table")?),
            "lua actions global",
        )?;
        err(lua.load(src).exec(), "lua actions file")?;

        let actions: mlua::Table = err(lua.globals().get("actions"), "lua actions get")?;
        let mut names = Vec::new();
        for pair in actions.pairs::<String, mlua::Function>() {
            let (name, _) = err(pair, "lua actions entries")?;
            names.push(name);
        }
        names.sort();
        Ok(Self { lua, names })
    }

    pub fn call(&self, name: &str) -> Result<(), String> {
        let actions: mlua::Table = err(self.lua.globals().get("actions"), "lua actions get")?;
        let f: mlua::Function = err(actions.get(name), &format!("lua action {name}"))?;
        err(f.call::<()>(()), &format!("lua action {name} failed"))
    }
}

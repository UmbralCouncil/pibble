use mlua::{Function, Lua, Table};
use std::{cell::RefCell, rc::Rc};

pub enum Command {
    Tab,
    Close,
    Split(bool),
    Type(String),
    Find(String),
    Goto(bool),
    SelectTab(usize),
    FocusPane(usize),
}

pub struct Actions {
    lua: Lua,
    pub names: Vec<String>,
    pub pending: Rc<RefCell<Vec<Command>>>,
}

impl Actions {
    pub fn load(path: &str) -> mlua::Result<Self> {
        let source = std::fs::read_to_string(path)?;
        let lua = Lua::new();
        let globals = lua.globals();
        for name in ["io", "os", "debug", "package"] {
            globals.set(name, mlua::Value::Nil)?;
        }
        let api = lua.create_table()?;
        let pending = Rc::new(RefCell::new(Vec::new()));
        macro_rules! bind {
            ($name:literal, $arg:pat_param, $ty:ty, $cmd:expr) => {{
                let queue = pending.clone();
                api.set(
                    $name,
                    lua.create_function(move |_, $arg: $ty| {
                        queue.borrow_mut().push($cmd);
                        Ok(())
                    })?,
                )?;
            }};
        }
        bind!("new_tab", _, (), Command::Tab);
        bind!("close_tab", _, (), Command::Close);
        bind!("type", s, String, Command::Type(s));
        bind!("split", v, bool, Command::Split(v));
        bind!("find", s, String, Command::Find(s));
        bind!("goto_command", v, bool, Command::Goto(v));
        for (name, command) in [
            ("select_tab", Command::SelectTab as fn(usize) -> Command),
            ("focus_pane", Command::FocusPane),
        ] {
            let queue = pending.clone();
            api.set(
                name,
                lua.create_function(move |_, index: usize| {
                    let index = index
                        .checked_sub(1)
                        .ok_or_else(|| mlua::Error::runtime("indices start at 1"))?;
                    queue.borrow_mut().push(command(index));
                    Ok(())
                })?,
            )?;
        }
        globals.set("pibble", api)?;
        globals.set("actions", lua.create_table()?)?;
        lua.load(source).set_name(path).exec()?;
        let mut names = globals
            .get::<Table>("actions")?
            .pairs::<String, Function>()
            .map(|pair| pair.map(|(name, _)| name))
            .collect::<mlua::Result<Vec<_>>>()?;
        names.sort();
        Ok(Self {
            lua,
            names,
            pending,
        })
    }
    pub fn call(
        &self,
        name: &str,
        tab: usize,
        tabs: usize,
        pane: usize,
        panes: usize,
        title: &str,
    ) -> mlua::Result<()> {
        let context = self.lua.create_table()?;
        context.set("tab", tab + 1)?;
        context.set("tab_count", tabs)?;
        context.set("pane", pane + 1)?;
        context.set("pane_count", panes)?;
        context.set("title", title)?;
        self.lua
            .globals()
            .get::<Table>("actions")?
            .get::<Function>(name)?
            .call(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_action_keeps_lua_state_and_orders_workspace_commands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("actions.lua");
        std::fs::write(
            &path,
            r#"
            local count = 0
            actions.demo = function(ctx)
                assert(ctx.tab == 2 and ctx.tab_count == 3 and ctx.pane == 1 and ctx.pane_count == 2 and ctx.title == "test")
                pibble.select_tab(1)
                pibble.focus_pane(2)
                count = count + 1
                pibble.new_tab()
                pibble.type(tostring(count))
            end
        "#,
        )
        .unwrap();
        let actions = Actions::load(path.to_str().unwrap()).unwrap();
        assert_eq!(actions.names, ["demo"]);
        for expected in ["1", "2"] {
            actions.call("demo", 1, 3, 0, 2, "test").unwrap();
            assert!(matches!(actions.pending.take().as_slice(),
                [Command::SelectTab(0), Command::FocusPane(1), Command::Tab, Command::Type(value)] if value == expected));
        }
    }
}

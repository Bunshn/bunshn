//! The folders projects are made of, and choosing them on the computer.

use bunshn_protocol::{FolderList, ORCHESTRATOR_PROJECT, Project, ProjectId, Request, Response};

use crate::memory::NoteProject;
use crate::{Core, CoreError, failed, lock, model::State, setup::Part};

/// A folder on the computer.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Folder {
    pub name: String,
    pub path: String,
    /// Holds a repository.
    pub git: bool,
}

/// What a project works in.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct ProjectFolders {
    /// Its own folder, where agents start. Without one each thread has an empty one.
    pub own: Option<Folder>,
    /// The others.
    pub more: Vec<Folder>,
}

/// A look into a folder on the computer.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Look {
    pub here: Folder,
    /// "" at the top.
    pub up: String,
    pub inside: Vec<Folder>,
    /// Where to start looking: the home folder, the drives.
    pub places: Vec<Folder>,
    /// It can be added.
    pub free: bool,
}

/// The last part of `path`, or all of it at the top of a drive.
fn leaf(path: &str) -> &str {
    let name = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next();
    name.filter(|n| !n.is_empty() && !n.ends_with(':'))
        .unwrap_or(path)
}

fn folder(path: &str) -> Folder {
    Folder {
        name: leaf(path).to_owned(),
        path: path.to_owned(),
        git: false,
    }
}

/// `path` to compare with another: Windows takes both slashes, and any case.
fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.trim_end_matches('/');
    if path.as_bytes().get(1) == Some(&b':') {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

/// `inner` is `outer` or lies in it.
fn holds(outer: &str, inner: &str) -> bool {
    let (outer, inner) = (plain(outer), plain(inner));
    let rest = inner.strip_prefix(&outer);
    rest.is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

impl State {
    /// The project with this id, unless it is the one of threads without a project.
    fn real_project(&self, id: &str) -> Option<&Project> {
        let its = |p: &&Project| p.id.0 == id && p.main_thread().is_some();
        self.projects.iter().find(its)
    }

    /// `path` can be added to `project`, or be a new one. The server has the last word.
    fn free(&self, path: &str, project: Option<&str>) -> bool {
        let Some(id) = project else {
            return !self.projects.iter().any(|p| plain(&p.path) == plain(path));
        };
        self.real_project(id).is_some_and(|p| {
            let mut its = p
                .folder()
                .into_iter()
                .chain(p.folders.iter().map(String::as_str));
            !its.any(|f| holds(f, path) || holds(path, f))
        })
    }

    /// Where to look first: beside the project, or beside the one last worked in.
    fn look_from(&self, project: Option<&str>) -> Option<String> {
        let p = self.project_for_new(project)?;
        Some(format!("{}/..", p.folder()?))
    }

    fn look(&self, list: FolderList, project: Option<&str>) -> Look {
        let gap = if list.path.contains('\\') { '\\' } else { '/' };
        let top = list.path.trim_end_matches(gap);
        let inside = list.folders.into_iter().map(|f| Folder {
            path: format!("{top}{gap}{}", f.name),
            name: f.name,
            git: f.git,
        });
        let places = list.places.into_iter().map(|p| Folder {
            name: p.name,
            path: p.path,
            git: false,
        });
        Look {
            inside: inside.collect(),
            places: places.collect(),
            up: list.parent.unwrap_or_default(),
            free: self.free(&list.path, project),
            here: folder(&list.path),
        }
    }
}

#[uniffi::export]
impl Core {
    /// The projects of the computer in use that have folders: those of the settings.
    pub fn folder_projects(&self) -> Vec<NoteProject> {
        let me = lock(&self.inner);
        let projects = me.state.projects.iter();
        let its = projects.filter(|p| p.main_thread().is_some() && p.id.0 != ORCHESTRATOR_PROJECT);
        its.map(|p| NoteProject {
            id: p.id.0.clone(),
            name: p.name.clone(),
        })
        .collect()
    }

    /// The folders of a project; `None` if it is gone, or cannot have any.
    pub fn project_folders(&self, project_id: String) -> Option<ProjectFolders> {
        let me = lock(&self.inner);
        let p = me.state.real_project(&project_id)?;
        Some(ProjectFolders {
            own: p.folder().map(folder),
            more: p.folders.iter().map(|f| folder(f)).collect(),
        })
    }

    /// What is in the folder `path` on the computer, for adding one to a project, or a new
    /// project. Without `path`, the look starts beside the projects there are.
    pub async fn look(
        &self,
        path: Option<String>,
        project_id: Option<String>,
    ) -> Result<Look, CoreError> {
        let browse = |path| self.ask(Request::BrowseFolders { path });
        let project = project_id.as_deref();
        let first = match path {
            Some(p) => browse(Some(p)).await,
            None => {
                let from = lock(&self.inner).state.look_from(project);
                match browse(from).await {
                    // It may be gone: start at home.
                    Err(_) => browse(None).await,
                    there => there,
                }
            }
        };
        match first? {
            Response::Folders(list) => Ok(lock(&self.inner).state.look(list, project)),
            _ => Err(failed("Unexpected answer")),
        }
    }

    pub async fn add_folder(&self, project_id: String, path: String) -> Result<(), CoreError> {
        self.set_folders(project_id, |folders| folders.push(path))
            .await
    }

    /// Take a folder out of a project. It stays on the computer.
    pub async fn remove_folder(&self, project_id: String, path: String) -> Result<(), CoreError> {
        self.set_folders(project_id, |folders| folders.retain(|f| *f != path))
            .await
    }

    /// Make a folder a project and write a new thread in it. One that is being written moves there.
    pub async fn add_project(&self, path: String) -> Result<(), CoreError> {
        let Response::Project(p) = self.ask(Request::AddProject { path }).await? else {
            return Err(failed("Unexpected answer"));
        };
        let id = p.id.0.clone();
        let moved = {
            let mut me = lock(&self.inner);
            // Its event may still be on the way.
            me.state
                .apply_event(bunshn_protocol::Event::ProjectAdded(p));
            let moved = me.state.pick(Part::Project, &id).is_some();
            me.save();
            moved
        };
        if moved {
            self.listener.changed();
        } else {
            self.new_thread(Some(id));
        }
        Ok(())
    }
}

impl Core {
    async fn set_folders(
        &self,
        id: String,
        change: impl FnOnce(&mut Vec<String>),
    ) -> Result<(), CoreError> {
        let mut folders = {
            let me = lock(&self.inner);
            let p = me.state.real_project(&id);
            p.ok_or_else(|| failed("The project is gone"))?
                .folders
                .clone()
        };
        change(&mut folders);
        let project_id = ProjectId(id);
        let set = Request::SetProjectFolders {
            project_id,
            folders,
        };
        self.ask(set).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{FolderEntry, Place, ThreadId};

    use super::*;
    use crate::model::tests::project;

    fn state() -> State {
        let mut p = project("p", "Shop");
        p.path = r"C:\Work\shop".into();
        p.folders = vec![r"C:\Work\web".into()];
        let mut none = project("n", "No project");
        none.default_thread_id = ThreadId(String::new());
        let mut s = State::default();
        s.projects = vec![p, none];
        s
    }

    #[test]
    fn a_folder_that_overlaps_the_project_cannot_be_added() {
        let s = state();
        let free = |path: &str| s.free(path, Some("p"));
        assert!(free(r"C:\Work\shop-app") && free(r"D:\web"));
        for taken in [r"c:/work/SHOP", r"C:\Work\web\css", r"C:\Work", r"C:\"] {
            assert!(!free(taken), "{taken}");
        }
        // Unix tells upper from lower case.
        assert!(holds("/", "/srv") && holds("/srv", "/srv/a") && !holds("/srv", "/SRV/a"));
        // A new project may lie in another, but not be the same.
        assert!(s.free(r"C:\Work\web", None) && !s.free(r"C:\Work\shop\", None));
        // One without a folder can get any.
        let mut bare = state();
        (bare.projects[0].path, bare.projects[0].folders) = (String::new(), Vec::new());
        assert!(bare.free("/srv", Some("p")) && bare.free(r"D:\web", Some("p")));
        assert_eq!(bare.look_from(None), None);
        // "No project" has no folders.
        assert!(!s.free(r"D:\web", Some("n")));
        assert_eq!(s.look_from(Some("n")), None);
        assert_eq!(s.look_from(None).as_deref(), Some(r"C:\Work\shop/.."));
    }

    #[test]
    fn a_look_has_the_full_path_of_each_folder() {
        let list = |path: &str| FolderList {
            path: path.into(),
            parent: None,
            folders: vec![FolderEntry {
                name: "a".into(),
                git: true,
            }],
            places: vec![Place {
                name: "Home".into(),
                path: "/home/me".into(),
            }],
        };
        let s = state();
        for (path, name, a) in [
            (r"C:\", r"C:\", r"C:\a"),
            (r"C:\x", "x", r"C:\x\a"),
            ("/", "/", "/a"),
            ("/srv", "srv", "/srv/a"),
        ] {
            let look = s.look(list(path), None);
            assert_eq!((&*look.here.name, &*look.inside[0].path), (name, a));
        }
    }
}

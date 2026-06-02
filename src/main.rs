use futures::join;
use itertools::Itertools;
use std::{
    collections::{BTreeSet, HashMap},
    fmt::{self, Display},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use strum::Display;
use tokio::runtime::Runtime;

use canvas_lms_api::{
    Canvas, CanvasError,
    resources::{types::EnrollmentType, user::UserId},
};
use canvas_tui::{
    canvas::config::{CanvasConfig, CanvasConfigOption},
    tui::config::{TuiConfig, TuiConfigOption, default_config_path},
};
use inquire::{self, Select, Text, validator::Validation};
use inquire_derive::Selectable;
use thiserror::Error;

use std::default::Default;

fn tui_config() -> TuiConfig {
    let default_path = CONFIG_PATH.lock().unwrap().to_string_lossy().into_owned();

    let config_path = Text::new("Config path:")
        .with_default(default_path.as_str())
        .with_validator(|input: &str| {
            if Path::new(input).exists() {
                Ok(Validation::Valid)
            } else {
                Ok(Validation::Invalid("Path does not exist".into()))
            }
        })
        .prompt()
        .unwrap();

    TuiConfig::load(Path::new(&config_path)).unwrap()
}

#[derive(Debug, Copy, Clone, Display, Selectable)]
enum MenuOption {
    #[strum(to_string = "Courses")]
    Courses,
    #[strum(to_string = "Configure")]
    Configure,
}

fn main_menu() {
    match MenuOption::select("What shall we do?")
        .prompt_skippable()
        .unwrap()
    {
        Some(MenuOption::Courses) => browse_courses(),
        Some(MenuOption::Configure) => configure(),
        None => (),
    };
}

fn enrollment_type_label(t: &EnrollmentType) -> &'static str {
    match t {
        EnrollmentType::StudentEnrollment => "Student",
        EnrollmentType::TeacherEnrollment => "Teacher",
        EnrollmentType::TaEnrollment => "TA",
        EnrollmentType::DesignerEnrollment => "Designer",
        EnrollmentType::ObserverEnrollment => "Observer",
        EnrollmentType::Unknown => "Unknown",
    }
}

#[derive(Debug)]
struct CourseEnrollment {
    course: canvas_lms_api::resources::course::Course,
    enrollment: Option<canvas_lms_api::resources::enrollment::Enrollment>,
}

impl Display for CourseEnrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let course_name = self.course.name.as_deref().unwrap_or("?");
        let created_at = self
            .enrollment
            .as_ref()
            .and_then(|e| e.created_at)
            .map(|t| t.to_rfc2822())
            .unwrap_or("?".to_string());

        write!(f, "{} ({})", course_name, created_at)
    }
}

#[derive(Debug, Error)]
enum CanvasGetError {
    #[error("Base URL is not set")]
    MissingBaseUrl,
    #[error("Access token is not set")]
    MissingAccessToken,
    #[error("Canvas error: {0}")]
    CanvasError(#[from] canvas_lms_api::CanvasError),
}

fn get_canvas() -> Result<Canvas, CanvasGetError> {
    let (base_url, access_token) = {
        let mut config = CONFIG.lock().unwrap();
        let canvas = config
            .canvas_config
            .get_or_insert_with(CanvasConfig::default);

        (
            canvas
                .base_url
                .clone()
                .ok_or(CanvasGetError::MissingBaseUrl)?,
            canvas
                .access_token
                .clone()
                .ok_or(CanvasGetError::MissingAccessToken)?,
        )
    };

    Canvas::new(base_url.as_str(), access_token.as_str()).map_err(CanvasGetError::CanvasError)
}

async fn get_course_items(canvas: &Canvas) -> Result<Vec<CourseEnrollment>, CanvasError> {
    let user = canvas.get_user(UserId::Current).await?;
    let (courses, terms) = join!(
        canvas.get_courses().collect_all(),
        user.get_enrollments().collect_all()
    );
    let (courses, terms) = (courses?, terms?);

    let mut terms_by_course_id = terms
        .into_iter()
        .map(|e| {
            (
                e.course_id
                    .expect(format!("Enrollment {} is missing a course ID", e.id).as_str()),
                e,
            )
        })
        .collect::<HashMap<_, _>>();

    let mut items = courses
        .into_iter()
        .map(|c| {
            let e = terms_by_course_id.remove(&c.id);
            CourseEnrollment {
                course: c,
                enrollment: e,
            }
        })
        .collect::<Vec<_>>();

    items.sort_by(|a, b| {
        let [a_time, b_time] = [a, b].map(|e| e.enrollment.as_ref().and_then(|e| e.created_at));

        a_time.cmp(&b_time).reverse().then_with(|| {
            // This must satisfy an order (maybe partial is enough?)
            let name_ordering = Ord::cmp(&a.course.name, &b.course.name);

            match (&a.course.name, &b.course.name) {
                (Some(_), Some(_)) => name_ordering,
                _ => name_ordering.reverse(), // throw None course names to the back
            }
        })
    });

    return Ok(items);
}

fn browse_courses() -> () {
    let canvas = get_canvas().unwrap();

    let rt = Runtime::new().unwrap();
    let course_items = rt.block_on(get_course_items(&canvas)).unwrap();

    let course_enrollment = Select::new("Select a course:", course_items)
        .with_page_size(10)
        .prompt()
        .unwrap();
    let assignments = rt
        .block_on(course_enrollment.course.get_assignments().collect_all())
        .unwrap();

    dbg!(&assignments);

    let mut assignments_grouped = assignments
        .into_iter()
        .into_group_map_by(|a| a.assignment_group_id.unwrap_or(0));
    assignments_grouped
        .iter_mut()
        .for_each(|(_, mut vals)| vals.sort_by(|a, b| a.due_at.cmp(&b.due_at)));

    let print = assignments_grouped
        .iter()
        .map(|(k, v)| {
            (
                k,
                v.iter()
                    .map(|x| x.name.as_deref().unwrap_or("?"))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    dbg!(print);

    // let items = match result {
    //     Ok(i) => i,
    //     Err(e) => {
    //         println!("Error fetching courses: {e}");
    //         return;
    //     }
    // };

    // if items.is_empty() {
    //     println!("No courses found.");
    //     return;
    // }

    // loop {
    //     let choice = inquire::Select::new("Select a course:", items.iter().collect())
    //         .prompt_skippable()
    //         .unwrap();

    //     match choice {
    //         None => break,
    //         Some(item) => {
    //             let c = &item.course;
    //             println!();
    //             println!("Term:     {}", item.term_name.as_deref().unwrap_or("—"));
    //             println!("Name:     {}", c.name.as_deref().unwrap_or("—"));
    //             println!("Code:     {}", c.course_code.as_deref().unwrap_or("—"));
    //             println!("Role:     {}", item.role.as_deref().unwrap_or("—"));
    //             println!(
    //                 "State:    {}",
    //                 c.workflow_state
    //                     .as_ref()
    //                     .map(|s| format!("{:?}", s))
    //                     .unwrap_or("—".into())
    //             );
    //             println!(
    //                 "Start:    {}",
    //                 c.start_at.map(|d| d.to_string()).unwrap_or("—".into())
    //             );
    //             println!(
    //                 "End:      {}",
    //                 c.end_at.map(|d| d.to_string()).unwrap_or("—".into())
    //             );
    //             println!(
    //                 "Students: {}",
    //                 c.total_students
    //                     .map(|n| n.to_string())
    //                     .unwrap_or("—".into())
    //             );
    //             println!("Timezone: {}", c.time_zone.as_deref().unwrap_or("—"));
    //             println!();
    //             Text::new("(press Enter to go back)")
    //                 .prompt_skippable()
    //                 .ok();
    //         }
    //     }
    // }
}

fn configure() {
    match TuiConfigOption::select("What would you like to configure?")
        .prompt_skippable()
        .unwrap()
    {
        Some(TuiConfigOption::CanvasConfig) => configure_canvas(),
        None => (),
    }
}

fn configure_canvas() {
    let mut config = CONFIG.lock().unwrap();
    let canvas = config
        .canvas_config
        .get_or_insert_with(CanvasConfig::default);

    loop {
        let configure_choice = CanvasConfigOption::select("Edit which Canvas configuration?")
            .prompt_skippable()
            .unwrap();

        let (field, name) = match configure_choice {
            Some(CanvasConfigOption::BaseUrl) => (&mut canvas.base_url, "Base URL"),
            Some(CanvasConfigOption::AccessToken) => (&mut canvas.access_token, "Access Token"),
            None => break,
        };

        let current = field.as_deref().unwrap_or("").to_string();

        let new_value = Text::new(&format!("{}:", name))
            .with_default(&current)
            .prompt()
            .unwrap();

        *field = Some(new_value);
    }
}

static CONFIG_PATH: LazyLock<Mutex<PathBuf>> =
    LazyLock::new(|| Mutex::new(default_config_path().clone()));
static CONFIG: LazyLock<Mutex<TuiConfig>> = LazyLock::new(|| Mutex::new(tui_config()));

fn main() {
    LazyLock::force(&CONFIG);

    main_menu();

    let config = CONFIG.lock().unwrap();
    let path = CONFIG_PATH.lock().unwrap();
    config.write_config(&path).unwrap();

    println!("\nMade with ❤️ by Rob. Bye now! :)")
}

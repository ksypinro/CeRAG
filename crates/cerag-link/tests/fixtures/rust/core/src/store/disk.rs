use super::super::model::User;

pub fn persist(u: &User) -> bool {
    u.save()  // @cand core/src/model.rs#User::save
}
